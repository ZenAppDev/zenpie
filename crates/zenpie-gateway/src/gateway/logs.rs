//! 网关结构化持久日志（ 09-persistence-and-caching.md
//!
//! - 内存保留最近 `500` 条环形缓冲供 `/api/v1/logs` 瞬时读取；
//! - 独立异步刷盘协程每 `500 ms` 或每累积 `64` 条批量追加至 `~/.zenpie/logs/zenpie-YYYY-MM-DD.jsonl`（权限 `0600`）；
//! - 写入内存与落盘前一律过宿主凭据脱敏管线（KeyPool 明文 + 常见凭证前缀），绝不落盘明文密钥；
//! - 单文件超 `16 MiB` 自动分片滚动；启动与每日清理超过 `7 天` 或总容量超 `128 MiB` 的最旧日志；
//! - 重启后从最新 JSONL 尾部回填最近 `500` 条，排障不断档。

use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::Notify;
use zenpie_api::LogEntry;
use zenpie_host::wasm::{EventSink, HostKeyPools, LogRecord, LogSink};

/// 内存环形缓冲保留条数（也是重启回填条数，）。
pub const MEMORY_LOG_CAPACITY: usize = 500;
/// 累积满多少条立即触发异步刷盘。
pub const FLUSH_BATCH_THRESHOLD: usize = 64;
/// 定时刷盘周期。
pub const FLUSH_INTERVAL: Duration = Duration::from_millis(500);
/// 单文件分片上限：16 MiB。
pub const MAX_LOG_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// 日志保留天数：7 天。
pub const LOG_RETENTION_DAYS: u64 = 7;
/// 日志目录总容量上限：128 MiB。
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
    io_lock: Mutex<()>,
    ring: Mutex<VecDeque<LogEntry>>,
    pending: Mutex<Vec<DiskLogLine>>,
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
            io_lock: Mutex::new(()),
            ring: Mutex::new(backfilled),
            pending: Mutex::new(Vec::new()),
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
            pending.len() == 1 || pending.len() >= FLUSH_BATCH_THRESHOLD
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
        let _io = self.io_lock.lock().unwrap_or_else(PoisonError::into_inner);
        let batch: Vec<DiskLogLine> = {
            let mut pending = self.pending.lock().unwrap_or_else(PoisonError::into_inner);
            if pending.is_empty() {
                return;
            }
            std::mem::take(&mut *pending)
        };
        let _ = fs::create_dir_all(&self.logs_dir);
        let now = zenpie_x::now_unix_secs();
        let date = zenpie_x::local_time::local_ymd_string(now);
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

    /// 清空内存环形缓冲与待写队列，并清理磁盘日志文件（活动句柄原地截断归零）。
    pub fn clear(&self) -> std::io::Result<zenpie_x::logging::ClearLogsSummary> {
        let _io = self.io_lock.lock().unwrap_or_else(PoisonError::into_inner);
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.ring
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        zenpie_x::logging::clear_log_files(&self.logs_dir)
    }

    fn prune(&self) {
        let _io = self.io_lock.lock().unwrap_or_else(PoisonError::into_inner);
        prune_logs(
            &self.logs_dir,
            zenpie_x::now_unix_secs(),
            MAX_TOTAL_LOG_BYTES,
        );
    }

    fn pending_len(&self) -> usize {
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// 启动事件驱动的批量刷盘与按需滚动清理协程（空闲期完全挂起，零定时轮询），
    /// 随网关 `shutdown` 优雅退出并执行最后一次 flush。
    pub async fn run_flusher(self: Arc<Self>, mut shutdown: tokio::sync::watch::Receiver<bool>) {
        let mut last_prune_secs = zenpie_x::now_unix_secs();
        loop {
            if self.pending_len() == 0 {
                let stop = tokio::select! {
                    _ = shutdown.wait_for(|stop| *stop) => true,
                    () = self.notify.notified() => false,
                };
                if stop {
                    self.flush();
                    break;
                }
            }

            if self.pending_len() < FLUSH_BATCH_THRESHOLD {
                let coalesce = tokio::time::sleep(FLUSH_INTERVAL);
                tokio::pin!(coalesce);
                loop {
                    tokio::select! {
                        _ = shutdown.wait_for(|stop| *stop) => {
                            self.flush();
                            return;
                        }
                        () = &mut coalesce => break,
                        () = self.notify.notified() => {
                            if self.pending_len() >= FLUSH_BATCH_THRESHOLD {
                                break;
                            }
                        }
                    }
                }
            }

            self.flush();
            let now = zenpie_x::now_unix_secs();
            if now.saturating_sub(last_prune_secs) >= 3600 {
                self.prune();
                last_prune_secs = now;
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
    fn emit(&self, _plugin_id: &str, _module_id: &str, _event: Value) {}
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

/// 凭据脱敏：复用统一零正则脱敏管线（活跃 KeyPool 明文 + 常见 token 前缀 + URL 内联认证口令）。
fn redact_message(keypools: &HostKeyPools, raw: &str) -> String {
    super::pipeline::redact_observer_text(keypools, &[], raw)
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

fn parse_jsonl_sort_key(name: &str) -> Option<(String, u32)> {
    let rest = name.strip_prefix("zenpie-")?.strip_suffix(".jsonl")?;
    let date = rest.get(..10)?;
    let bytes = date.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
    {
        return None;
    }
    let suffix = rest.get(10..)?;
    let shard = if suffix.is_empty() {
        0
    } else {
        suffix.strip_prefix('.')?.parse::<u32>().ok()?
    };
    Some((date.to_string(), shard))
}

fn list_log_files_sorted(logs_dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(logs_dir) else {
        return Vec::new();
    };
    let mut keyed: Vec<((String, u32), PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let ft = e.file_type().ok()?;
            if ft.is_symlink() || !ft.is_file() {
                return None;
            }
            let name = e.file_name().to_str()?.to_string();
            let key = parse_jsonl_sort_key(&name)?;
            Some((key, e.path()))
        })
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    keyed.into_iter().map(|(_, p)| p).collect()
}

/// 逆向流式读尾的单块缓冲大小（64 KiB），避免重启回填整份 16 MiB JSONL 造成启动内存尖峰。
const TAIL_CHUNK_BYTES: usize = 64 * 1024;
/// 单个 JSONL 分片逆向读尾的最大字节预算（4 MiB，对齐 `zenpie_x::logging::read_log_tail`）。
const MAX_TAIL_READ_BYTES_PER_FILE: u64 = 4 * 1024 * 1024;
/// 单行最大重组上限（1 MiB），防止无换行损坏分片导致无界分配。
const MAX_TAIL_LINE_BYTES: usize = 1024 * 1024;

fn try_push_log_line(raw: &[u8], out_rev: &mut Vec<LogEntry>) {
    let trimmed = raw.strip_suffix(b"\r").unwrap_or(raw);
    if trimmed.is_empty() {
        return;
    }
    if let Ok(parsed) = serde_json::from_slice::<DiskLogLine>(trimmed) {
        out_rev.push(parsed.into());
    }
}

/// 以 64 KiB 逆向分块流式读取单个 JSONL 分片尾部至多 `need` 条合法日志（按倒序追加到 `out_rev`）。
fn read_jsonl_tail_reverse(path: &Path, need: usize, out_rev: &mut Vec<LogEntry>) {
    if need == 0 {
        return;
    }
    let Ok(mut file) = File::open(path) else {
        return;
    };
    let Ok(file_len) = file.metadata().map(|m| m.len()) else {
        return;
    };
    if file_len == 0 {
        return;
    }
    let min_offset = file_len.saturating_sub(MAX_TAIL_READ_BYTES_PER_FILE);
    let mut offset = file_len;
    let mut chunk_buf = vec![0u8; TAIL_CHUNK_BYTES];
    let mut trailing: Vec<u8> = Vec::new();
    let mut scratch: Vec<u8> = Vec::new();
    let start_len = out_rev.len();

    while offset > min_offset && out_rev.len() - start_len < need {
        let chunk_start = offset
            .saturating_sub(TAIL_CHUNK_BYTES as u64)
            .max(min_offset);
        let chunk_len = (offset - chunk_start) as usize;
        if file.seek(SeekFrom::Start(chunk_start)).is_err() {
            break;
        }
        let buf = &mut chunk_buf[..chunk_len];
        if file.read_exact(buf).is_err() {
            break;
        }

        let mut end = chunk_len;
        while let Some(nl) = buf[..end].iter().rposition(|&b| b == b'\n') {
            let seg = &buf[nl + 1..end];
            if trailing.is_empty() {
                try_push_log_line(seg, out_rev);
            } else {
                if seg.len().saturating_add(trailing.len()) <= MAX_TAIL_LINE_BYTES {
                    scratch.clear();
                    scratch.extend_from_slice(seg);
                    scratch.extend_from_slice(&trailing);
                    try_push_log_line(&scratch, out_rev);
                }
                trailing.clear();
            }
            end = nl;
            if out_rev.len() - start_len >= need {
                return;
            }
        }

        let prefix = &buf[..end];
        if !prefix.is_empty() {
            if prefix.len().saturating_add(trailing.len()) <= MAX_TAIL_LINE_BYTES {
                scratch.clear();
                scratch.extend_from_slice(prefix);
                scratch.extend_from_slice(&trailing);
                std::mem::swap(&mut trailing, &mut scratch);
            } else {
                trailing.clear();
            }
        }
        offset = chunk_start;
    }

    if offset == 0 && !trailing.is_empty() && out_rev.len() - start_len < need {
        try_push_log_line(&trailing, out_rev);
    }
}

fn backfill_tail(logs_dir: &Path, limit: usize) -> VecDeque<LogEntry> {
    if limit == 0 {
        return VecDeque::new();
    }
    let files = list_log_files_sorted(logs_dir);
    let mut collected_rev = Vec::with_capacity(limit);
    // 从最新分片起逆向分块流式回填，攒够 limit 条即止，不再整文件读入内存。
    for path in files.iter().rev().take(4) {
        let remaining = limit.saturating_sub(collected_rev.len());
        if remaining == 0 {
            break;
        }
        read_jsonl_tail_reverse(path, remaining, &mut collected_rev);
    }
    collected_rev.reverse();
    VecDeque::from(collected_rev)
}

fn prune_logs(logs_dir: &Path, now_secs: u64, max_total_bytes: u64) {
    let cutoff = now_secs.saturating_sub(LOG_RETENTION_DAYS * 86_400);
    let cutoff_date = zenpie_x::local_time::local_ymd_string(cutoff);
    let mut files = list_log_files_sorted(logs_dir);
    files.retain(|path| {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        // 提取 zenpie-YYYY-MM-DD
        let date = parse_jsonl_sort_key(name).map(|(d, _)| d);
        if date.as_deref().is_some_and(|d| d < cutoff_date.as_str()) {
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
    fn local_date_string_matches_local_day_start() {
        let now = 1_700_000_000u64;
        let date = zenpie_x::local_time::local_ymd_string(now);
        assert_eq!(date.len(), 10);
        let day_start = zenpie_x::local_time::local_day_start_unix_secs(now);
        assert_eq!(zenpie_x::local_time::local_ymd_string(day_start), date);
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
        assert!(entries[0].message.contains("••••"));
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

    #[test]
    fn backfill_tail_streams_multi_chunk_utf8_and_spans_files_chronologically() {
        let tmp = tempfile::tempdir().expect("tmp");
        let older = tmp.path().join("zenpie-2026-12-10.jsonl");
        let newer = tmp.path().join("zenpie-2026-12-11.jsonl");

        // Build > 200 KiB older file (spanning multiple 64 KiB chunks) with multi-byte UTF-8 and CRLF.
        let mut older_buf = String::new();
        for idx in 0u64..1200 {
            let line = serde_json::to_string(&DiskLogLine {
                ts: 1000 + idx,
                plugin: "zenpie".into(),
                level: "info".into(),
                target: "chunk".into(),
                message: format!("中文多字节日志条目-{idx:04}-{}", "测".repeat(50)),
            })
            .expect("json");
            older_buf.push_str(&line);
            if idx % 2 == 0 {
                older_buf.push_str("\r\n");
            } else {
                older_buf.push('\n');
            }
            if idx == 1195 {
                older_buf.push_str("{corrupt-json-line\n");
            }
        }
        assert!(older_buf.len() > TAIL_CHUNK_BYTES * 3);
        fs::write(&older, older_buf.as_bytes()).expect("write older");

        // Newer file has only 3 entries (no trailing newline on last line).
        let mut newer_buf = String::new();
        for idx in 0u64..3 {
            if idx > 0 {
                newer_buf.push('\n');
            }
            newer_buf.push_str(
                &serde_json::to_string(&DiskLogLine {
                    ts: 5000 + idx,
                    plugin: "zenpie".into(),
                    level: "warn".into(),
                    target: "newer".into(),
                    message: format!("new-{idx}"),
                })
                .expect("json"),
            );
        }
        fs::write(&newer, newer_buf.as_bytes()).expect("write newer");

        // Request last 10 entries: should get 7 from older (ts 2193..=2199) + 3 from newer (5000..=5002).
        let tail = backfill_tail(tmp.path(), 10);
        assert_eq!(tail.len(), 10);
        let ts_list: Vec<u64> = tail.iter().map(|e| e.ts).collect();
        assert_eq!(
            ts_list,
            vec![2193, 2194, 2195, 2196, 2197, 2198, 2199, 5000, 5001, 5002]
        );
        assert!(tail[0].message.contains("中文多字节日志条目-1193"));
        assert_eq!(tail[9].message, "new-2");

        // Request last 2 entries: satisfied purely from newer file without reading older file.
        let tail2 = backfill_tail(tmp.path(), 2);
        let ts2: Vec<u64> = tail2.iter().map(|e| e.ts).collect();
        assert_eq!(ts2, vec![5001, 5002]);
        assert!(backfill_tail(tmp.path(), 0).is_empty());
    }

    #[test]
    fn shards_sort_numerically_for_backfill_and_prune_and_clear_empties_state() {
        let tmp = tempfile::tempdir().expect("tmp");
        let names = [
            "zenpie-2026-12-10.10.jsonl",
            "zenpie-2026-12-10.2.jsonl",
            "zenpie-2026-12-10.1.jsonl",
            "zenpie-2026-12-10.jsonl",
        ];
        for (idx, name) in names.iter().enumerate() {
            let ts = match *name {
                "zenpie-2026-12-10.jsonl" => 100u64,
                "zenpie-2026-12-10.1.jsonl" => 101,
                "zenpie-2026-12-10.2.jsonl" => 102,
                _ => 110,
            };
            let line = serde_json::to_string(&DiskLogLine {
                ts,
                plugin: "zenpie".into(),
                level: "info".into(),
                target: "shard".into(),
                message: format!("shard-{idx}-{ts}"),
            })
            .expect("json");
            fs::write(tmp.path().join(name), format!("{line}\n")).expect("write");
        }

        let sorted: Vec<String> = list_log_files_sorted(tmp.path())
            .into_iter()
            .filter_map(|p| p.file_name().and_then(|n| n.to_str()).map(str::to_string))
            .collect();
        assert_eq!(
            sorted,
            vec![
                "zenpie-2026-12-10.jsonl",
                "zenpie-2026-12-10.1.jsonl",
                "zenpie-2026-12-10.2.jsonl",
                "zenpie-2026-12-10.10.jsonl",
            ]
        );

        let tail = backfill_tail(tmp.path(), 2);
        let ts_list: Vec<u64> = tail.iter().map(|e| e.ts).collect();
        assert_eq!(ts_list, vec![102, 110]);

        let pools = Arc::new(HostKeyPools::default());
        let sink = PersistentLogSink::open(tmp.path().to_path_buf(), pools);
        sink.record_gateway("info", "test", "pending-before-clear");
        assert!(!sink.recent().is_empty());
        let cleared = sink.clear().expect("clear");
        assert_eq!(cleared.removed_files, 4);
        assert!(cleared.freed_bytes > 0);
        assert!(sink.recent().is_empty());
        // Flushing after clear must not recreate removed files from stale pending queue.
        sink.flush();
        assert!(list_log_files_sorted(tmp.path()).is_empty());
    }
}
