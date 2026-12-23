use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use arc_swap::ArcSwap;
use serde_json::Value;

use crate::bus::{ErrorCode, PluginError};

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
            Some("ok") => KeyOutcome::Ok,
            Some("quota-exhausted") => KeyOutcome::QuotaExhausted(retry),
            Some("rate-limited") => KeyOutcome::RateLimited(retry),
            Some("unauthorized") => KeyOutcome::Unauthorized,
            _ => KeyOutcome::TransientError,
        }
    }
}

pub trait KeyPoolRegistry: Send + Sync + 'static {
    fn acquire(&self, plugin_id: &str, pool_id: &str) -> Result<KeyLease, PluginError>;
    fn report(&self, plugin_id: &str, pool_id: &str, key_id: &str, outcome: KeyOutcome);
    fn redact(&self, text: &str) -> String {
        text.to_string()
    }
}

const MAX_RETIRED_REDACT_SECRETS: usize = 64;

struct PoolEntry {
    pool: zenpie_core::KeyPool,
    secrets: Mutex<BTreeMap<u64, String>>,
    last_leased: Mutex<Option<zenpie_core::KeyId>>,
}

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
    pools: Mutex<BTreeMap<String, BTreeMap<String, Arc<PoolEntry>>>>,
    retired_redact_secrets: Mutex<VecDeque<String>>,
    redact_secrets: ArcSwap<Vec<String>>,
    on_report: Mutex<Option<KeyPoolReportHook>>,
    on_change: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl fmt::Debug for HostKeyPools {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let pools = self.pools.lock().unwrap_or_else(PoisonError::into_inner);
        let keys: Vec<(&str, &str)> = pools
            .iter()
            .flat_map(|(plugin_id, by_pool)| {
                by_pool
                    .keys()
                    .map(move |pool_id| (plugin_id.as_str(), pool_id.as_str()))
            })
            .collect();
        f.debug_struct("HostKeyPools")
            .field("pools", &keys)
            .finish()
    }
}

impl HostKeyPools {
    pub fn all_keys_match_prefix(&self, plugin_id: &str, pool_id: &str, prefix: &str) -> bool {
        let entry = {
            let pools = self.pools.lock().unwrap_or_else(PoisonError::into_inner);
            pools
                .get(plugin_id)
                .and_then(|by_pool| by_pool.get(pool_id))
                .cloned()
        };
        let Some(entry) = entry else {
            return false;
        };
        let secrets = entry.secrets.lock().unwrap_or_else(PoisonError::into_inner);
        !secrets.is_empty() && secrets.values().all(|raw| raw.trim().starts_with(prefix))
    }

    pub fn set_on_change(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        *self
            .on_change
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(cb);
    }

    fn notify_change(&self) {
        let cb = self
            .on_change
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(cb) = cb {
            cb();
        }
    }

    fn retire_redact_secret(&self, raw: &str) {
        let mut tokens = Vec::new();
        collect_redactable_tokens(raw, &mut tokens);
        if tokens.is_empty() {
            return;
        }
        let mut retired = self
            .retired_redact_secrets
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for tok in tokens {
            if !retired.contains(&tok) {
                if retired.len() >= MAX_RETIRED_REDACT_SECRETS {
                    retired.pop_front();
                }
                retired.push_back(tok);
            }
        }
    }

    fn refresh_redact_snapshot(&self, pools: &BTreeMap<String, BTreeMap<String, Arc<PoolEntry>>>) {
        let mut secrets = Vec::new();
        for entry in pools.values().flat_map(|by_pool| by_pool.values()) {
            let map = entry.secrets.lock().unwrap_or_else(PoisonError::into_inner);
            for raw in map.values() {
                collect_redactable_tokens(raw, &mut secrets);
            }
        }
        {
            let retired = self
                .retired_redact_secrets
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            secrets.extend(retired.iter().cloned());
        }
        secrets.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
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
        let secrets: BTreeMap<u64, String> = keys
            .iter()
            .map(|(slot, s)| (slot.id.0, s.clone()))
            .collect();
        let slots = keys.into_iter().map(|(slot, _)| slot).collect();
        let entry = PoolEntry {
            pool: zenpie_core::KeyPool::new(config, slots, clock),
            secrets: Mutex::new(secrets),
            last_leased: Mutex::new(None),
        };
        let mut pools = self.pools.lock().unwrap_or_else(PoisonError::into_inner);
        let replaced = if let Some(by_pool) = pools.get_mut(plugin_id) {
            by_pool.insert(pool_id.to_string(), Arc::new(entry))
        } else {
            let mut by_pool = BTreeMap::new();
            by_pool.insert(pool_id.to_string(), Arc::new(entry));
            pools.insert(plugin_id.to_string(), by_pool);
            None
        };
        if let Some(old_entry) = replaced {
            let old_secrets = old_entry
                .secrets
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            for old_raw in old_secrets.values() {
                self.retire_redact_secret(old_raw);
            }
        }
        self.refresh_redact_snapshot(&pools);
    }

    pub fn update_key_secret(
        &self,
        plugin_id: &str,
        pool_id: &str,
        key_id: u64,
        new_secret: String,
        reset_health: bool,
    ) -> bool {
        self.update_key_secret_if(plugin_id, pool_id, key_id, new_secret, reset_health, |_| {
            true
        })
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
            let pools = self.pools.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(entry) = pools
                .get(plugin_id)
                .and_then(|by_pool| by_pool.get(pool_id))
            else {
                return false;
            };
            let prev = {
                let mut map = entry.secrets.lock().unwrap_or_else(PoisonError::into_inner);
                let Some(slot) = map.get_mut(&key_id) else {
                    return false;
                };
                if !expected(slot.as_str()) {
                    return false;
                }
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
        let mut reported = false;
        {
            let pools = self.pools.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(entry) = pools
                .get(plugin_id)
                .and_then(|by_pool| by_pool.get(pool_id))
            else {
                return false;
            };
            let matched = {
                let map = entry.secrets.lock().unwrap_or_else(PoisonError::into_inner);
                map.get(&key_id).is_some_and(|cur| expected(cur.as_str()))
            };
            if !matched {
                return false;
            }
            let report = outcome_report(outcome);
            if let Some(report) = report {
                entry.pool.report(zenpie_core::KeyId(key_id), report);
                reported = true;
            }
        }
        if reported {
            self.notify_change();
        }
        let hook = self
            .on_report
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(cb) = hook {
            cb(plugin_id, pool_id, &key_id.to_string(), outcome);
        }
        true
    }

    pub fn key_health(
        &self,
        plugin_id: &str,
        pool_id: &str,
        key_id: u64,
    ) -> Option<zenpie_core::Health> {
        let entry = self.entry(plugin_id, pool_id)?;
        entry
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
        let Some(entry) = self.entry(plugin_id, pool_id) else {
            return Vec::new();
        };
        let health_by_id: BTreeMap<u64, zenpie_core::Health> = entry
            .pool
            .snapshot()
            .into_iter()
            .map(|s| (s.id.0, s.health()))
            .collect();
        let secrets = entry.secrets.lock().unwrap_or_else(PoisonError::into_inner);
        secrets
            .iter()
            .map(|(&id, raw)| {
                let health = health_by_id
                    .get(&id)
                    .copied()
                    .unwrap_or(zenpie_core::Health::Healthy);
                (id, raw.clone(), health)
            })
            .collect()
    }

    pub fn all_pool_entries(&self) -> Vec<(String, String, u64, String, zenpie_core::Health)> {
        let snapshot: Vec<(String, String, Arc<PoolEntry>)> = {
            let pools = self.pools.lock().unwrap_or_else(PoisonError::into_inner);
            pools
                .iter()
                .flat_map(|(plugin_id, by_pool)| {
                    by_pool.iter().map(move |(pool_id, entry)| {
                        (plugin_id.clone(), pool_id.clone(), Arc::clone(entry))
                    })
                })
                .collect()
        };
        let mut out = Vec::new();
        for (plugin_id, pool_id, entry) in snapshot {
            let health_by_id: BTreeMap<u64, zenpie_core::Health> = entry
                .pool
                .snapshot()
                .into_iter()
                .map(|s| (s.id.0, s.health()))
                .collect();
            let secrets = entry.secrets.lock().unwrap_or_else(PoisonError::into_inner);
            for (&id, raw) in secrets.iter() {
                let health = health_by_id
                    .get(&id)
                    .copied()
                    .unwrap_or(zenpie_core::Health::Healthy);
                out.push((plugin_id.clone(), pool_id.clone(), id, raw.clone(), health));
            }
        }
        out
    }

    pub fn remove(&self, plugin_id: &str, pool_id: &str) -> bool {
        let mut pools = self.pools.lock().unwrap_or_else(PoisonError::into_inner);
        let removed = if let Some(by_pool) = pools.get_mut(plugin_id) {
            let hit = by_pool.remove(pool_id).is_some();
            if by_pool.is_empty() {
                pools.remove(plugin_id);
            }
            hit
        } else {
            false
        };
        if removed {
            self.refresh_redact_snapshot(&pools);
        }
        removed
    }

    pub fn retain_pools<F>(&self, mut keep: F)
    where
        F: FnMut(&str, &str) -> bool,
    {
        let mut pools = self.pools.lock().unwrap_or_else(PoisonError::into_inner);
        let mut changed = false;
        pools.retain(|plugin_id, by_pool| {
            let before = by_pool.len();
            by_pool.retain(|pool_id, _| keep(plugin_id, pool_id));
            if by_pool.len() != before {
                changed = true;
            }
            !by_pool.is_empty()
        });
        if changed {
            self.refresh_redact_snapshot(&pools);
        }
    }

    pub fn reset_key_health(&self, plugin_id: &str, pool_id: &str, key_id: u64) -> bool {
        let Some(entry) = self.entry(plugin_id, pool_id) else {
            return false;
        };
        entry.pool.reset_health(zenpie_core::KeyId(key_id));
        self.notify_change();
        true
    }

    fn entry(&self, plugin_id: &str, pool_id: &str) -> Option<Arc<PoolEntry>> {
        self.pools
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(plugin_id)
            .and_then(|by_pool| by_pool.get(pool_id))
            .cloned()
    }

    pub fn report_key_outcome(
        &self,
        plugin_id: &str,
        pool_id: &str,
        key_id: Option<&str>,
        outcome: KeyOutcome,
    ) -> bool {
        if let Some(kid) = key_id.map(str::trim).filter(|s| !s.is_empty()) {
            if self.entry(plugin_id, pool_id).is_none() {
                return false;
            }
            self.report(plugin_id, pool_id, kid, outcome);
            return true;
        }
        let Some(entry) = self.entry(plugin_id, pool_id) else {
            return false;
        };
        let last = *entry
            .last_leased
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(id) = last else {
            return false;
        };
        self.report(plugin_id, pool_id, &id.0.to_string(), outcome);
        true
    }

    pub fn report_last_quota_exhausted(
        &self,
        plugin_id: &str,
        pool_id: &str,
        retry_after: Option<Duration>,
    ) -> bool {
        self.report_key_outcome(
            plugin_id,
            pool_id,
            None,
            KeyOutcome::QuotaExhausted(retry_after),
        )
    }

    pub fn has_available_key(&self, plugin_id: &str, pool_id: &str) -> bool {
        self.entry(plugin_id, pool_id)
            .is_some_and(|e| e.pool.has_available())
    }

    pub fn snapshot(&self, plugin_id: &str, pool_id: &str) -> Vec<zenpie_core::KeySlot> {
        self.entry(plugin_id, pool_id)
            .map(|e| e.pool.snapshot())
            .unwrap_or_default()
    }

    pub fn set_on_report(&self, hook: KeyPoolReportHook) {
        *self
            .on_report
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(hook);
    }

    pub fn export_health(&self, now_unix_ms: u64) -> Vec<PersistedKeyHealth> {
        let pools = self.pools.lock().unwrap_or_else(PoisonError::into_inner);
        let mut out = Vec::new();
        for (plugin_id, by_pool) in pools.iter() {
            for (pool_id, entry) in by_pool {
                for slot in entry.pool.snapshot() {
                    match slot.health() {
                        zenpie_core::Health::Invalid => out.push(PersistedKeyHealth {
                            plugin_id: plugin_id.clone(),
                            pool_id: pool_id.clone(),
                            key_id: slot.id.0,
                            status: "invalid".into(),
                            cooldown_until_unix_ms: None,
                            consecutive_failures: entry.pool.consecutive_failures(slot.id),
                        }),
                        zenpie_core::Health::Cooldown => {
                            if let Some(rem) = entry.pool.remaining_cooldown(slot.id) {
                                let rem_ms = u64::try_from(rem.as_millis()).unwrap_or(u64::MAX);
                                out.push(PersistedKeyHealth {
                                    plugin_id: plugin_id.clone(),
                                    pool_id: pool_id.clone(),
                                    key_id: slot.id.0,
                                    status: "cooldown".into(),
                                    cooldown_until_unix_ms: Some(
                                        now_unix_ms.saturating_add(rem_ms),
                                    ),
                                    consecutive_failures: entry.pool.consecutive_failures(slot.id),
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        out
    }

    pub fn restore_health(&self, records: &[PersistedKeyHealth], now_unix_ms: u64) {
        let pools = self.pools.lock().unwrap_or_else(PoisonError::into_inner);
        for rec in records {
            let Some(entry) = pools
                .get(&rec.plugin_id)
                .and_then(|by_pool| by_pool.get(&rec.pool_id))
            else {
                continue;
            };
            match rec.status.as_str() {
                "invalid" => entry.pool.restore_health(
                    zenpie_core::KeyId(rec.key_id),
                    zenpie_core::Health::Invalid,
                    None,
                    rec.consecutive_failures,
                ),
                "cooldown" => {
                    if let Some(until) = rec.cooldown_until_unix_ms
                        && until > now_unix_ms
                    {
                        let rem = Duration::from_millis(until - now_unix_ms);
                        entry.pool.restore_health(
                            zenpie_core::KeyId(rec.key_id),
                            zenpie_core::Health::Cooldown,
                            Some(rem),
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
        let secret = entry
            .secrets
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&id.0)
            .cloned()
            .ok_or_else(|| PluginError::internal("KeyPool 缺少明文"))?;
        *entry
            .last_leased
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(id);
        Ok(KeyLease {
            key_id: id.0.to_string(),
            secret,
        })
    }

    fn report(&self, plugin_id: &str, pool_id: &str, key_id: &str, outcome: KeyOutcome) {
        let (Some(entry), Ok(id)) = (self.entry(plugin_id, pool_id), key_id.parse::<u64>()) else {
            return;
        };
        let report = outcome_report(outcome);
        if let Some(report) = report {
            entry.pool.report(zenpie_core::KeyId(id), report);
            self.notify_change();
        }
        let hook = self
            .on_report
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(cb) = hook {
            cb(plugin_id, pool_id, key_id, outcome);
        }
    }

    fn redact(&self, text: &str) -> String {
        let secrets = self.redact_secrets.load();
        if secrets.is_empty() {
            return text.to_string();
        }
        let mut out = text.to_string();
        for secret in secrets.iter() {
            if out.contains(secret.as_str()) {
                out = out.replace(secret.as_str(), "••••");
            }
        }
        out
    }
}

fn collect_redactable_tokens(raw: &str, out: &mut Vec<String>) {
    if raw.len() >= 4 {
        out.push(raw.to_string());
    }
    extract_json_secret_fields(raw, out);
}

fn push_secret_fields(map: &serde_json::Map<String, Value>, out: &mut Vec<String>) {
    for key in [
        "access_token",
        "accessToken",
        "refresh_token",
        "refreshToken",
        "client_secret",
        "clientSecret",
        "id_token",
        "idToken",
    ] {
        if let Some(val) = map.get(key).and_then(Value::as_str) {
            let s = val.trim();
            if s.len() >= 4 {
                out.push(s.to_string());
            }
        }
    }
}

fn extract_json_secret_fields(raw: &str, out: &mut Vec<String>) {
    let trimmed = raw.trim_start();
    if !trimmed.starts_with('{') {
        return;
    }
    let Ok(Value::Object(map)) = zenpie_x::json::from_str::<Value>(trimmed) else {
        return;
    };
    push_secret_fields(&map, out);
    if let Some(Value::Object(tokens)) = map.get("tokens") {
        push_secret_fields(tokens, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redact_scrubs_json_oauth_token_and_client_secret_fields() {
        let pools = HostKeyPools::default();
        let blob = serde_json::json!({
            "auth_type": "mcp_oauth",
            "access_token": "at_secret_987654321",
            "refresh_token": "rt_secret_abcdefghi",
            "client_secret": "cs_secret_xyz123456",
            "client_id": "public-cid",
            "expires_at": 1_700_003_600
        })
        .to_string();
        pools.insert(
            "sample-mcp",
            "mcp-notion-oauth",
            zenpie_core::PoolConfig::default(),
            vec![(zenpie_core::KeySlot::new(zenpie_core::KeyId(1)), blob)],
            Arc::new(zenpie_core::SystemClock),
        );

        let line = "Authorization: Bearer at_secret_987654321 refresh=rt_secret_abcdefghi cs=cs_secret_xyz123456 cid=public-cid";
        let scrubbed = pools.redact(line);
        assert!(!scrubbed.contains("at_secret_987654321"));
        assert!(!scrubbed.contains("rt_secret_abcdefghi"));
        assert!(!scrubbed.contains("cs_secret_xyz123456"));
        assert!(scrubbed.contains("public-cid"));
    }

    #[test]
    fn update_key_secret_updates_in_place_resets_health_and_redacts_old_and_new_tokens() {
        let pools = HostKeyPools::default();
        let old_blob = serde_json::json!({
            "auth_type": "oauth",
            "access_token": "at_old_token_111111",
            "refresh_token": "rt_old_token_222222",
        })
        .to_string();
        let other_blob = "sk-other-key-999999".to_string();
        pools.insert(
            "provider-codex",
            "codex",
            zenpie_core::PoolConfig::default(),
            vec![
                (zenpie_core::KeySlot::new(zenpie_core::KeyId(7)), old_blob),
                (zenpie_core::KeySlot::new(zenpie_core::KeyId(9)), other_blob),
            ],
            Arc::new(zenpie_core::SystemClock),
        );

        pools.report("provider-codex", "codex", "7", KeyOutcome::Unauthorized);
        assert_eq!(
            pools.key_health("provider-codex", "codex", 7),
            Some(zenpie_core::Health::Invalid)
        );

        let new_blob = serde_json::json!({
            "auth_type": "oauth",
            "access_token": "at_new_token_333333",
            "refresh_token": "rt_new_token_444444",
        })
        .to_string();
        assert!(pools.update_key_secret("provider-codex", "codex", 7, new_blob.clone(), true,));
        assert_eq!(
            pools.key_health("provider-codex", "codex", 7),
            Some(zenpie_core::Health::Healthy)
        );

        let entries = pools.pool_entries("provider-codex", "codex");
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].0, 7);
        assert_eq!(entries[0].1, new_blob);
        assert_eq!(entries[1].0, 9);
        assert_eq!(entries[1].1, "sk-other-key-999999");

        let log_line = "old=at_old_token_111111 old_rt=rt_old_token_222222 new=at_new_token_333333 new_rt=rt_new_token_444444";
        let scrubbed = pools.redact(log_line);
        assert!(!scrubbed.contains("at_old_token_111111"));
        assert!(!scrubbed.contains("rt_old_token_222222"));
        assert!(!scrubbed.contains("at_new_token_333333"));
        assert!(!scrubbed.contains("rt_new_token_444444"));
    }

    #[test]
    fn update_key_secret_if_and_report_if_reject_stale_secret_without_clobbering() {
        let pools = HostKeyPools::default();
        let fresh_secret = serde_json::json!({
            "auth_type": "oauth",
            "access_token": "at_fresh_relogin_1111",
            "refresh_token": "rt_fresh_relogin_2222",
        })
        .to_string();
        pools.insert(
            "provider-codex",
            "codex",
            zenpie_core::PoolConfig::default(),
            vec![(
                zenpie_core::KeySlot::new(zenpie_core::KeyId(3)),
                fresh_secret.clone(),
            )],
            Arc::new(zenpie_core::SystemClock),
        );

        let stale_update = pools.update_key_secret_if(
            "provider-codex",
            "codex",
            3,
            serde_json::json!({
                "auth_type": "oauth",
                "access_token": "at_stale_3333",
                "refresh_token": "rt_stale_4444",
            })
            .to_string(),
            true,
            |cur| cur.contains("rt_old_origin"),
        );
        assert!(!stale_update, "predicate mismatch must reject stale write");

        let entries = pools.pool_entries("provider-codex", "codex");
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].1, fresh_secret);

        let stale_report = pools.report_if_secret_matches(
            "provider-codex",
            "codex",
            3,
            KeyOutcome::Unauthorized,
            |cur| cur.contains("rt_old_origin"),
        );
        assert!(
            !stale_report,
            "predicate mismatch must reject stale unauthorized report"
        );
        assert_eq!(
            pools.key_health("provider-codex", "codex", 3),
            Some(zenpie_core::Health::Healthy)
        );

        let matched_report = pools.report_if_secret_matches(
            "provider-codex",
            "codex",
            3,
            KeyOutcome::Unauthorized,
            |cur| cur.contains("rt_fresh_relogin_2222"),
        );
        assert!(matched_report);
        assert_eq!(
            pools.key_health("provider-codex", "codex", 3),
            Some(zenpie_core::Health::Invalid)
        );
    }
}
