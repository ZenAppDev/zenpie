//! 网关结构化持久日志（11-persistence-and-caching.md §3.3）。
//!
//! - 内存保留最近 `500` 条环形缓冲供 `/api/v1/logs` 瞬时读取；
//! - 独立异步刷盘协程每 `500 ms` 或每累积 `64` 条批量追加至 `~/.zenpie/logs/zenpie-YYYY-MM-DD.jsonl`（权限 `0600`）；
//! - 写入内存与落盘前一律过宿主凭据脱敏管线（KeyPool 明文 + 常见凭证前缀），绝不落盘明文密钥；
//! - 单文件超 `16 MiB` 自动分片滚动；启动与每日清理超过 `7 天` 或总容量超 `128 MiB` 的最旧日志；
//! - 重启后从最新 JSONL 尾部回填最近 `500` 条，排障不断档。

use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Notify;
use zenpie_api::LogEntry;
use zenpie_host::wasm::{EventSink, HostKeyPools, KeyPoolRegistry, LogRecord, LogSink};

/// 内存环形缓冲保留条数（也是重启回填条数，§3.3）。
pub const MEMORY_LOG_CAPACITY: usize = 500;
/// 累积满多少条立即触发异步刷盘（§3.3）。
pub const FLUSH_BATCH_THRESHOLD: usize = 64;
/// 定时刷盘周期（§3.3）。
pub const FLUSH_INTERVAL: Duration = Duration::from_millis(500);
/// 单文件分片上限：16 MiB（§3.3）。
pub const MAX_LOG_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// 日志保留天数：7 天（§3.3）。
pub const LOG_RETENTION_DAYS: u64 = 7;
/// 日志目录总容量上限：128 MiB（§3.3）。
pub const MAX_TOTAL_LOG_BYTES: u64 = 128 * 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiskLogLine {
    ts: u64,
    plugin: String,
    level: String,
    #[serde(default)]
    target: String,
    message: String,
}

impl From<DiskLogLine> for LogEntry {
    fn from(d: DiskLogLine) -> Self {
        Self {
            ts: d.ts,
            plugin: d.plugin,
            level: d.level,
            target: d.target,
            message: d.message,
        }
    }
}

/// 内存环形缓冲 + JSONL 持久刷盘日志汇。
pub struct PersistentLogSink {
    logs_dir: PathBuf,
    keypools: Arc<HostKeyPools>,
    ring: Mutex<VecDeque<LogEntry>>,
    pending: Mutex<Vec<DiskLogLine>>,
    events: Mutex<VecDeque<(String, String, Value)>>,
    notify: Arc<Notify>,
    max_file_bytes: u64,
    on_entry: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl std::fmt::Debug for PersistentLogSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PersistentLogSink")
            .field("logs_dir", &self.logs_dir)
            .finish_non_exhaustive()
    }
}

impl PersistentLogSink {
    /// 打开日志目录、清理过期/超容日志，并从最新 JSONL 尾部回填最近 `500` 条记录。
    pub fn open(logs_dir: PathBuf, keypools: Arc<HostKeyPools>) -> Self {
        let _ = fs::create_dir_all(&logs_dir);
        let _ = zenpie_x::dirs::restrict_dir(&logs_dir);
        prune_logs(&logs_dir, zenpie_x::now_unix_secs(), MAX_TOTAL_LOG_BYTES);
        let backfilled = backfill_tail(&logs_dir, MEMORY_LOG_CAPACITY);
        Self {
            logs_dir,
            keypools,
            ring: Mutex::new(backfilled),
            pending: Mutex::new(Vec::new()),
            events: Mutex::new(VecDeque::new()),
            notify: Arc::new(Notify::new()),
            max_file_bytes: MAX_LOG_FILE_BYTES,
            on_entry: Mutex::new(None),
        }
    }

    /// 注册日志写入回调（供网关向已连接的桌面端推送实时监控 SSE 事件；无订阅者时零开销）。
    pub fn set_on_entry(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        *self.on_entry.lock().unwrap_or_else(PoisonError::into_inner) = Some(cb);
    }

    /// 供网关自身记录脱敏审计/运行日志。
    pub fn record_gateway(&self, level: &str, target: &str, message: impl AsRef<str>) {
        self.push_entry(
            "zenpie".into(),
            level.to_string(),
            target.to_string(),
            message.as_ref(),
        );
    }

    /// 构造持有本日志汇弱引用的运行期 `tracing` 转发回调（网关释放后自动静默卸载，零内存泄漏）。
    pub fn into_runtime_log_callback(self: &Arc<Self>) -> zenpie_x::logging::RuntimeLogCallback {
        let weak = Arc::downgrade(self);
        Arc::new(move |level, target, message| {
            if let Some(sink) = weak.upgrade() {
                sink.record_gateway(level, target, message);
            }
        })
    }

    fn push_entry(&self, plugin: String, level: String, target: String, raw_message: &str) {
        let message = redact_message(&self.keypools, raw_message);
        let ts = zenpie_x::now_unix_secs();
        let entry = LogEntry {
            ts,
            plugin: plugin.clone(),
            level: level.clone(),
            target: target.clone(),
            message: message.clone(),
        };
        {
            let mut ring = self.ring.lock().unwrap_or_else(PoisonError::into_inner);
            if ring.len() >= MEMORY_LOG_CAPACITY {
                ring.pop_front();
            }
            ring.push_back(entry);
        }
        let should_notify = {
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            pending.push(DiskLogLine {
                ts,
                plugin,
                level,
                target,
                message,
            });
            pending.len() >= FLUSH_BATCH_THRESHOLD
        };
        if should_notify {
            self.notify.notify_one();
        }
        let cb = self
            .on_entry
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(cb) = cb {
            cb();
        }
    }

    /// 获取当前内存环形缓冲中的全部日志（按写入先后，已脱敏）。
    pub fn recent(&self) -> Vec<LogEntry> {
        self.ring
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

    /// 立即将待写队列刷盘至当日 JSONL 文件（出错或停机前调用）。
    pub fn flush(&self) {
        let batch: Vec<DiskLogLine> = {
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            if pending.is_empty() {
                return;
            }
            std::mem::take(&mut *pending)
        };
        let _ = fs::create_dir_all(&self.logs_dir);
        let now = zenpie_x::now_unix_secs();
        let date = utc_date_string(now);
        let path = select_active_log_file(&self.logs_dir, &date, self.max_file_bytes);
        let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) else {
            return;
        };
        let _ = zenpie_x::dirs::restrict_file(&path);
        for line in &batch {
            if let Ok(json) = serde_json::to_string(line) {
                let _ = writeln!(file, "{json}");
            }
        }
        let _ = file.flush();
    }

    /// 启动后台批量刷盘与每日清理协程，随网关 `shutdown` 优雅退出并执行最后一次 flush。
    pub async fn run_flusher(self: Arc<Self>, mut shutdown: tokio::sync::watch::Receiver<bool>) {
        let mut tick = tokio::time::interval(FLUSH_INTERVAL);
        let mut prune_tick = tokio::time::interval(Duration::from_secs(3600));
        loop {
            tokio::select! {
                _ = shutdown.wait_for(|stop| *stop) => {
                    self.flush();
                    break;
                }
                _ = self.notify.notified() => {
                    self.flush();
                }
                _ = tick.tick() => {
                    self.flush();
                }
                _ = prune_tick.tick() => {
                    prune_logs(&self.logs_dir, zenpie_x::now_unix_secs(), MAX_TOTAL_LOG_BYTES);
                }
            }
        }
    }
}

impl LogSink for PersistentLogSink {
    fn log(&self, record: LogRecord) {
        self.push_entry(
            record.plugin_id,
            level_name(record.level).to_string(),
            record.target,
            &record.message,
        );
    }
}

impl EventSink for PersistentLogSink {
    fn emit(&self, plugin_id: &str, module_id: &str, event: Value) {
        let mut events = self.events.lock().unwrap_or_else(PoisonError::into_inner);
        if events.len() >= MEMORY_LOG_CAPACITY {
            events.pop_front();
        }
        events.push_back((plugin_id.to_string(), module_id.to_string(), event));
    }
}

fn level_name(level: u8) -> &'static str {
    match level {
        0 => "trace",
        1 => "debug",
        2 => "info",
        3 => "warn",
        _ => "error",
    }
}

/// 凭据脱敏：先替换活跃 KeyPool 明文，再遮盖常见 token/key 字面量前缀与 URL 内联认证口令。
fn redact_message(keypools: &HostKeyPools, raw: &str) -> String {
    let mut s = keypools.redact(raw);
    for prefix in ["zpk_", "zpa_", "sk-", "ghp_", "github_pat_", "tvly-"] {
        while let Some(pos) = s.find(prefix) {
            let tail = &s[pos + prefix.len()..];
            let token_len = tail
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
                .count();
            if token_len < 6 {
                break;
            }
            let end = pos + prefix.len() + token_len;
            s.replace_range(pos..end, "[REDACTED]");
        }
    }
    redact_inline_url_credentials(&s)
}

fn redact_inline_url_credentials(text: &str) -> String {
    if !(text.contains("://") && text.contains('@')) {
        return text.to_string();
    }
    text.split_whitespace()
        .map(|token| {
            if token.contains("://") && token.contains('@') {
                let trimmed = token.trim_matches(|c: char| {
                    matches!(c, '(' | ')' | '[' | ']' | '"' | '\'' | ',' | ';')
                });
                let redacted = zenpie_x::proxy::redact_proxy_url(trimmed);
                if redacted != trimmed {
                    return token.replacen(trimmed, &redacted, 1);
                }
            }
            token.to_string()
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// 将 Unix 秒转为 UTC 日期 `YYYY-MM-DD`（Howard Hinnant 纯算术日历算法，零额外依赖）。
pub(crate) fn utc_date_string(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

fn select_active_log_file(logs_dir: &Path, date: &str, max_bytes: u64) -> PathBuf {
    let base = logs_dir.join(format!("zenpie-{date}.jsonl"));
    if fs::metadata(&base).map_or(true, |m| m.len() < max_bytes) {
        return base;
    }
    for idx in 1u32..1000 {
        let shard = logs_dir.join(format!("zenpie-{date}.{idx}.jsonl"));
        if fs::metadata(&shard).map_or(true, |m| m.len() < max_bytes) {
            return shard;
        }
    }
    base
}

fn jsonl_date_prefix(name: &str) -> Option<&str> {
    name.strip_prefix("zenpie-")
        .or_else(|| name.strip_prefix("zenpied-"))
}

fn list_log_files_sorted(logs_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(logs_dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| jsonl_date_prefix(n).is_some() && n.ends_with(".jsonl"))
        })
        .collect();
    files.sort();
    files
}

fn backfill_tail(logs_dir: &Path, limit: usize) -> VecDeque<LogEntry> {
    let files = list_log_files_sorted(logs_dir);
    let mut ring = VecDeque::with_capacity(limit);
    // 按时间升序从最后几个文件回填，保留最新 limit 条
    let start = files.len().saturating_sub(4);
    for path in &files[start..] {
        let Ok(text) = fs::read_to_string(path) else {
            continue;
        };
        for line in text.lines() {
            if let Ok(parsed) = serde_json::from_str::<DiskLogLine>(line) {
                if ring.len() >= limit {
                    ring.pop_front();
                }
                ring.push_back(parsed.into());
            }
        }
    }
    ring
}

fn prune_logs(logs_dir: &Path, now_secs: u64, max_total_bytes: u64) {
    let cutoff = now_secs.saturating_sub(LOG_RETENTION_DAYS * 86_400);
    let cutoff_date = utc_date_string(cutoff);
    let mut files = list_log_files_sorted(logs_dir);
    files.retain(|path| {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        // 提取 zenpie-YYYY-MM-DD（兼容历史 zenpied-YYYY-MM-DD）
        let date = jsonl_date_prefix(name)
            .and_then(|r| r.get(..10))
            .unwrap_or_default();
        if date.len() == 10 && date < cutoff_date.as_str() {
            let _ = zenpie_x::remove_if_exists(path);
            return false;
        }
        true
    });

    let mut total: u64 = files
        .iter()
        .filter_map(|p| fs::metadata(p).ok().map(|m| m.len()))
        .sum();
    for path in &files {
        if total <= max_total_bytes {
            break;
        }
        let len = fs::metadata(path).map_or(0, |m| m.len());
        let _ = zenpie_x::remove_if_exists(path);
        total = total.saturating_sub(len);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utc_date_formats_known_epochs() {
        assert_eq!(utc_date_string(0), "1970-01-01");
        assert_eq!(utc_date_string(1_700_000_000), "2023-11-14");
    }

    #[test]
    fn flushes_redacts_and_backfills_across_restart() {
        let tmp = tempfile::tempdir().expect("tmp");
        let pools = Arc::new(HostKeyPools::default());
        let sink = PersistentLogSink::open(tmp.path().to_path_buf(), Arc::clone(&pools));
        sink.log(LogRecord {
            plugin_id: "provider-std".into(),
            level: 2,
            target: "http".into(),
            message: "upstream ok with key sk-secret123456789".into(),
        });
        sink.flush();

        let sink2 = PersistentLogSink::open(tmp.path().to_path_buf(), pools);
        let entries = sink2.recent();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].plugin, "provider-std");
        assert_eq!(entries[0].level, "info");
        assert!(!entries[0].message.contains("sk-secret123456789"));
        assert!(entries[0].message.contains("[REDACTED]"));
    }

    #[test]
    fn runtime_callback_records_gateway_logs_redacts_secrets_and_notifies() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use zenpie_core::{KeyId, KeySlot, PoolConfig};

        let tmp = tempfile::tempdir().expect("tmp");
        let pools = Arc::new(HostKeyPools::default());
        pools.insert(
            "provider-demo",
            "default",
            PoolConfig::default(),
            vec![(KeySlot::new(KeyId(1)), "custom-upstream-key-xyz987".into())],
            Arc::new(crate::gateway::state::OffsetClock::default()),
        );

        let sink = Arc::new(PersistentLogSink::open(
            tmp.path().to_path_buf(),
            Arc::clone(&pools),
        ));
        let notified = Arc::new(AtomicUsize::new(0));
        let notified_cb = Arc::clone(&notified);
        sink.set_on_entry(Arc::new(move || {
            notified_cb.fetch_add(1, Ordering::SeqCst);
        }));

        let cb = sink.into_runtime_log_callback();
        cb(
            "warn",
            "gateway::proxy",
            "failed via http://alice:supersecret@127.0.0.1:7897 with custom-upstream-key-xyz987 and sk-tokenabcdef12345 and ghp_pat987654321",
        );
        sink.flush();

        assert_eq!(notified.load(Ordering::SeqCst), 1);
        let entries = sink.recent();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].plugin, "zenpie");
        assert_eq!(entries[0].level, "warn");
        assert_eq!(entries[0].target, "gateway::proxy");
        assert!(!entries[0].message.contains("supersecret"));
        assert!(
            entries[0]
                .message
                .contains("http://alice:***@127.0.0.1:7897")
        );
        assert!(!entries[0].message.contains("custom-upstream-key-xyz987"));
        assert!(!entries[0].message.contains("sk-tokenabcdef12345"));
        assert!(!entries[0].message.contains("ghp_pat987654321"));

        let files = list_log_files_sorted(tmp.path());
        assert_eq!(files.len(), 1);
        assert!(
            files[0]
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("zenpie-") && n.ends_with(".jsonl"))
        );

        // 释放 sink 后调用弱引用回调必须静默空操作且不崩溃
        drop(sink);
        cb("error", "gateway", "after drop");
    }
}
