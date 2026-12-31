use std::collections::VecDeque;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use zenpie_api::LogEntry;
use zenpie_host::wasm::{EventSink, HostKeyPools, LogRecord, LogSink};
use zenpie_x::json::Value;

pub const MEMORY_LOG_CAPACITY: usize = 500;
pub const FLUSH_BATCH_THRESHOLD: usize = 64;
pub const FLUSH_INTERVAL: Duration = Duration::from_millis(500);
pub const MAX_LOG_FILE_BYTES: u64 = 16 * 1024 * 1024;
pub const LOG_RETENTION_DAYS: u64 = 7;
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

    pub fn set_on_entry(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        *self.on_entry.lock().unwrap_or_else(PoisonError::into_inner) = Some(cb);
    }

    pub fn record_gateway(&self, level: &str, target: &str, message: impl AsRef<str>) {
        self.push_entry(
            "zenpie".into(),
            level.to_string(),
            target.to_string(),
            message.as_ref(),
        );
    }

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

    pub fn recent(&self) -> Vec<LogEntry> {
        self.ring
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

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
            if let Ok(json) = zenpie_x::json::to_string(line) {
                let _ = writeln!(file, "{json}");
            }
        }
        let _ = file.flush();
    }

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
    zenpie_x::sort::sort_by(&mut keyed, |a, b| a.0.cmp(&b.0));
    keyed.into_iter().map(|(_, p)| p).collect()
}

const TAIL_CHUNK_BYTES: usize = 64 * 1024;
const MAX_TAIL_READ_BYTES_PER_FILE: u64 = 4 * 1024 * 1024;
const MAX_TAIL_LINE_BYTES: usize = 1024 * 1024;

fn try_push_log_line(raw: &[u8], out_rev: &mut Vec<LogEntry>) {
    let trimmed = raw.strip_suffix(b"\r").unwrap_or(raw);
    if trimmed.is_empty() {
        return;
    }
    if let Ok(parsed) = zenpie_x::json::from_slice::<DiskLogLine>(trimmed) {
        out_rev.push(parsed.into());
    }
}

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
