use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use arc_swap::ArcSwap;
use serde_json::Value;

use crate::bus::{ErrorCode, PluginError};

/// 从池里领到的一把 Key。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyLease {
    /// 池内稳定标识（可以写日志）。
    pub key_id: String,
    /// Key 明文（只交给插件，不写日志）。
    pub secret: String,
}

/// 插件回报的一次 Key 使用结果（`keypool-report` 的 `outcome`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyOutcome {
    /// 成功。
    Ok,
    /// 明确确认的额度/余额耗尽（触发 Key 冷却与池内切换）。
    QuotaExhausted(Option<Duration>),
    /// 瞬态 `429` 速率限制（RPM/TPM/并发限流；未确认额度耗尽，不将 Key 拉黑进冷却）。
    RateLimited(Option<Duration>),
    /// `5xx`（含 502/503/504）或网络超时等暂时性错误（可重试，不将 Key 拉黑进冷却）。
    TransientError,
    /// `401` / `403` 凭证失效。
    Unauthorized,
}

impl KeyOutcome {
    /// 解析线上形态 `{"outcome": "...", "retry-after-ms": n}`；不认识的结果按暂时性错误处理。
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

/// 宿主 KeyPool 注册表：池按插件隔离，插件只能领自己的池。
pub trait KeyPoolRegistry: Send + Sync + 'static {
    /// 领一把健康 Key。
    fn acquire(&self, plugin_id: &str, pool_id: &str) -> Result<KeyLease, PluginError>;
    /// 回报使用结果，驱动冷却状态机。
    fn report(&self, plugin_id: &str, pool_id: &str, key_id: &str, outcome: KeyOutcome);
    /// 日志打码：把活跃池里出现的 Key 明文替换掉（03-plugin-abi.md 的「槽位与跨插件调用」一节）。
    fn redact(&self, text: &str) -> String {
        text.to_string()
    }
}

struct PoolEntry {
    pool: zenpie_core::KeyPool,
    secrets: BTreeMap<u64, String>,
    last_leased: Mutex<Option<zenpie_core::KeyId>>,
}

/// KeyPool 上报事件回调：参数依次为 `(plugin_id, pool_id, key_id, outcome)`。
pub type KeyPoolReportHook = Arc<dyn Fn(&str, &str, &str, KeyOutcome) + Send + Sync + 'static>;

/// 持久化到 `state/keypool-health.json` 的单把 Key 健康记录（09-persistence-and-caching.md 的「目录分工」一节）。
///
/// **安全约束**：严禁包含任何明文凭据，仅记录标识与冷却/失效状态。
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PersistedKeyHealth {
    /// 所属插件 id。
    pub plugin_id: String,
    /// 池 id。
    pub pool_id: String,
    /// Key 稳定 id。
    pub key_id: u64,
    /// 状态：`cooldown` 或 `invalid`。
    pub status: String,
    /// 冷却截止时间（Unix 毫秒，仅 `cooldown` 有值）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until_unix_ms: Option<u64>,
    /// 连续失败次数。
    #[serde(default)]
    pub consecutive_failures: u32,
}

/// 基于 [`zenpie_core::KeyPool`] 的注册表（脱敏明文表经 `ArcSwap` 无锁快照维护）。
#[derive(Default)]
pub struct HostKeyPools {
    pools: Mutex<BTreeMap<String, BTreeMap<String, Arc<PoolEntry>>>>,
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
    /// 注册健康状态变更回调（供 `zenpie serve` 触发 1s 防抖落盘至 `state/keypool-health.json`）。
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

    fn refresh_redact_snapshot(&self, pools: &BTreeMap<String, BTreeMap<String, Arc<PoolEntry>>>) {
        let mut secrets = Vec::new();
        for raw in pools
            .values()
            .flat_map(|by_pool| by_pool.values())
            .flat_map(|entry| entry.secrets.values())
        {
            if raw.len() >= 4 {
                secrets.push(raw.clone());
            }
            extract_json_secret_fields(raw, &mut secrets);
        }
        secrets.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        secrets.dedup();
        self.redact_secrets.store(Arc::new(secrets));
    }

    /// 为插件登记一个池。`keys` 为 `(配置, 明文)`，配置里的 `KeyId` 作为对外 `key-id`。
    pub fn insert(
        &self,
        plugin_id: &str,
        pool_id: &str,
        config: zenpie_core::PoolConfig,
        keys: Vec<(zenpie_core::KeySlot, String)>,
        clock: Arc<dyn zenpie_core::Clock>,
    ) {
        let secrets = keys
            .iter()
            .map(|(slot, s)| (slot.id.0, s.clone()))
            .collect();
        let slots = keys.into_iter().map(|(slot, _)| slot).collect();
        let entry = PoolEntry {
            pool: zenpie_core::KeyPool::new(config, slots, clock),
            secrets,
            last_leased: Mutex::new(None),
        };
        let mut pools = self.pools.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(by_pool) = pools.get_mut(plugin_id) {
            by_pool.insert(pool_id.to_string(), Arc::new(entry));
        } else {
            let mut by_pool = BTreeMap::new();
            by_pool.insert(pool_id.to_string(), Arc::new(entry));
            pools.insert(plugin_id.to_string(), by_pool);
        }
        self.refresh_redact_snapshot(&pools);
    }

    /// 移除一个 KeyPool（立即释放内存中的明文缓存），返回该池是否存在。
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

    /// 仅保留满足条件的池，用于配置变更后清理已删除池的内存明文。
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

    /// 将指定 Key 的运行态健康状态重置为健康（例如凭据轮换后清除 `invalid`/`cooldown`）。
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

    /// 网关在确认上游 `429` 响应体属于真实额度/余额耗尽时，冷却该池最近领出的 Key。
    /// 返回是否成功触发冷却（多 Key 池内存在其他健康 Key 时调用方可立即重试）。
    pub fn report_last_quota_exhausted(
        &self,
        plugin_id: &str,
        pool_id: &str,
        retry_after: Option<Duration>,
    ) -> bool {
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
        self.report(
            plugin_id,
            pool_id,
            &id.0.to_string(),
            KeyOutcome::QuotaExhausted(retry_after),
        );
        true
    }

    /// 池内当前是否还有处于 `Healthy` / `HalfOpen` / 已到期冷却状态的可用 Key（纯只读查询，不推进轮询游标）。
    pub fn has_available_key(&self, plugin_id: &str, pool_id: &str) -> bool {
        self.entry(plugin_id, pool_id)
            .is_some_and(|e| e.pool.has_available())
    }

    /// 某个池的健康快照。
    pub fn snapshot(&self, plugin_id: &str, pool_id: &str) -> Vec<zenpie_core::KeySlot> {
        self.entry(plugin_id, pool_id)
            .map(|e| e.pool.snapshot())
            .unwrap_or_default()
    }

    /// 登记 `keypool-report` 回报后的观察回调（供观察者总线发射 `keypool.outcome` 事件）。
    pub fn set_on_report(&self, hook: KeyPoolReportHook) {
        *self
            .on_report
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(hook);
    }

    /// 导出全部处于冷却或失效态的 Key 健康快照（绝不含任何明文凭据）。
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

    /// 从持久化记录恢复所有池的未过期冷却与失效状态（已过期冷却记录自动跳过）。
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
        let report = match outcome {
            KeyOutcome::Ok => Some(zenpie_core::Report::Success),
            // 仅确认额度耗尽（quota-exhausted）才进入池冷却；瞬态 429 与 5xx/502 绝不将 Key 拉黑
            KeyOutcome::QuotaExhausted(retry_after) => {
                Some(zenpie_core::Report::Cooling { retry_after })
            }
            KeyOutcome::RateLimited(_) | KeyOutcome::TransientError => None,
            KeyOutcome::Unauthorized => Some(zenpie_core::Report::InvalidCredential),
        };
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

fn extract_json_secret_fields(raw: &str, out: &mut Vec<String>) {
    let trimmed = raw.trim_start();
    if !trimmed.starts_with('{') {
        return;
    }
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) else {
        return;
    };
    for key in ["access_token", "refresh_token", "client_secret", "id_token"] {
        if let Some(val) = map.get(key).and_then(Value::as_str) {
            let s = val.trim();
            if s.len() >= 4 {
                out.push(s.to_string());
            }
        }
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
}
