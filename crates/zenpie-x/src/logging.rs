use std::cell::Cell;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, OnceLock, PoisonError, RwLock};
use std::thread::{self, JoinHandle};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use tracing::field::{Field, Visit};
use tracing::span::{Attributes, Id, Record};
use tracing::{Level, Metadata, Subscriber};

pub const DEFAULT_MAX_LOG_FILES: usize = 7;

const LOG_CHANNEL_CAP: usize = 4096;
const MAX_TAIL_READ_BYTES: u64 = 4 * 1024 * 1024;
const MIN_TAIL_READ_BYTES: u64 = 64 * 1024;

enum LogCommand {
    Write(Vec<u8>),
    Shutdown,
}

struct WorkerGuard {
    tx: SyncSender<LogCommand>,
    handle: Option<JoinHandle<()>>,
}

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        let _ = self.tx.send(LogCommand::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

pub struct LogGuard {
    _guard: Option<WorkerGuard>,
    file_enabled: bool,
}

impl fmt::Debug for LogGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LogGuard")
            .field("file_enabled", &self.file_enabled)
            .finish_non_exhaustive()
    }
}

impl LogGuard {
    #[must_use]
    pub fn is_file_enabled(&self) -> bool {
        self.file_enabled
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogFileEntry {
    pub name: String,
    pub path: PathBuf,
    pub size_bytes: u64,
    pub modified_at: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClearLogsSummary {
    pub freed_bytes: u64,
    pub removed_files: usize,
    pub truncated_files: usize,
}

pub type RuntimeLogCallback = Arc<dyn Fn(&str, &str, &str) + Send + Sync>;

static RUNTIME_LOG_SINK: OnceLock<RwLock<Option<RuntimeLogCallback>>> = OnceLock::new();
static HAS_RUNTIME_LOG_SINK: AtomicBool = AtomicBool::new(false);
static BRIDGE_LAYER_INSTALLED: AtomicBool = AtomicBool::new(false);

thread_local! {
    static IN_RUNTIME_LOG_BRIDGE: Cell<bool> = const { Cell::new(false) };
}

fn runtime_sink_slot() -> &'static RwLock<Option<RuntimeLogCallback>> {
    RUNTIME_LOG_SINK.get_or_init(|| RwLock::new(None))
}

pub fn set_runtime_log_sink(sink: Option<RuntimeLogCallback>) {
    let has = sink.is_some();
    *runtime_sink_slot()
        .write()
        .unwrap_or_else(PoisonError::into_inner) = sink;
    HAS_RUNTIME_LOG_SINK.store(has, Ordering::Release);
}

#[must_use]
pub fn is_runtime_log_bridge_active() -> bool {
    BRIDGE_LAYER_INSTALLED.load(Ordering::Acquire) && HAS_RUNTIME_LOG_SINK.load(Ordering::Acquire)
}

#[derive(Default)]
struct EventFieldVisitor {
    message: Option<String>,
    fields: Vec<(String, String)>,
}

impl EventFieldVisitor {
    fn push_kv(&mut self, field: &Field, val: String) {
        if field.name() == "message" {
            self.message = Some(val);
        } else {
            self.fields.push((field.name().to_string(), val));
        }
    }

    fn finish(self) -> String {
        let joined = self
            .fields
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join(", ");
        match (self.message, joined.is_empty()) {
            (Some(msg), true) => msg,
            (Some(msg), false) => format!("{msg} ({joined})"),
            (None, _) => joined,
        }
    }
}

macro_rules! impl_record_to_string {
    ($($method:ident : $ty:ty),+ $(,)?) => {
        $(fn $method(&mut self, field: &Field, value: $ty) { self.push_kv(field, value.to_string()); })+
    };
}

impl Visit for EventFieldVisitor {
    impl_record_to_string!(
        record_str: &str,
        record_i64: i64,
        record_u64: u64,
        record_i128: i128,
        record_u128: u128,
        record_bool: bool,
        record_f64: f64,
    );

    fn record_error(&mut self, field: &Field, value: &(dyn std::error::Error + 'static)) {
        self.push_kv(field, value.to_string());
    }

    fn record_debug(&mut self, field: &Field, value: &dyn fmt::Debug) {
        self.push_kv(field, format!("{value:?}"));
    }
}

#[derive(Clone)]
struct TargetFilter {
    default_level: Option<Level>,
    rules: Vec<(String, Level)>,
}

impl TargetFilter {
    fn allows(&self, target: &str, level: Level) -> bool {
        let best = self
            .rules
            .iter()
            .filter(|(p, _)| target.starts_with(p.as_str()))
            .max_by_key(|(p, _)| p.len())
            .map(|(_, l)| *l);
        best.or(self.default_level).is_some_and(|m| level <= m)
    }

    fn max_level_hint(&self) -> Level {
        self.rules
            .iter()
            .map(|(_, l)| *l)
            .chain(self.default_level)
            .max()
            .unwrap_or(Level::ERROR)
    }
}

fn parse_level(raw: &str) -> Option<Option<Level>> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "error" => Some(Some(Level::ERROR)),
        "warn" | "warning" => Some(Some(Level::WARN)),
        "info" => Some(Some(Level::INFO)),
        "debug" => Some(Some(Level::DEBUG)),
        "trace" => Some(Some(Level::TRACE)),
        "off" => Some(None),
        _ => None,
    }
}

fn parse_log_targets(spec: &str) -> Option<TargetFilter> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut filter = TargetFilter {
        default_level: Some(Level::ERROR),
        rules: Vec::new(),
    };
    let mut has_directive = false;
    for part in trimmed.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        if part.contains(['[', ']']) {
            return None;
        }
        if let Some((raw_target, raw_level)) = part.split_once('=') {
            if raw_level.contains('=') {
                return None;
            }
            let target = raw_target.trim();
            let level = parse_level(raw_level)?;
            if target.is_empty() {
                filter.default_level = level;
            } else if is_valid_target_path(target) {
                if let Some(l) = level {
                    filter.rules.push((target.to_string(), l));
                }
            } else {
                return None;
            }
        } else if let Some(level) = parse_level(part) {
            filter.default_level = level;
        } else if is_valid_target_path(part) {
            filter.rules.push((part.to_string(), Level::TRACE));
        } else {
            return None;
        }
        has_directive = true;
    }
    has_directive.then_some(filter)
}

fn is_valid_target_path(target: &str) -> bool {
    !target.is_empty()
        && target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'-' | b'.'))
}

fn default_log_targets() -> TargetFilter {
    std::env::var("ZENPIE_LOG")
        .ok()
        .and_then(|v| parse_log_targets(&v))
        .unwrap_or(TargetFilter {
            default_level: Some(Level::INFO),
            rules: Vec::new(),
        })
}

struct ZenpieSubscriber {
    filter: TargetFilter,
    file_tx: Option<SyncSender<LogCommand>>,
    also_stderr: bool,
}

impl Subscriber for ZenpieSubscriber {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        let level = *metadata.level();
        let target = metadata.target();
        self.filter.allows(target, level)
            || (level <= Level::INFO
                && target != "zenpie_host::wasm::imports"
                && HAS_RUNTIME_LOG_SINK.load(Ordering::Relaxed))
    }

    fn new_span(&self, _span: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _span: &Id, _values: &Record<'_>) {}
    fn record_follows_from(&self, _span: &Id, _follows: &Id) {}
    fn enter(&self, _span: &Id) {}
    fn exit(&self, _span: &Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        let meta = event.metadata();
        let (level, target) = (*meta.level(), meta.target());
        let write_out =
            (self.file_tx.is_some() || self.also_stderr) && self.filter.allows(target, level);
        let write_bridge = level <= Level::INFO
            && target != "zenpie_host::wasm::imports"
            && HAS_RUNTIME_LOG_SINK.load(Ordering::Acquire);
        if !write_out && !write_bridge {
            return;
        }
        let mut visitor = EventFieldVisitor::default();
        event.record(&mut visitor);
        let formatted = visitor.finish();
        if write_out {
            let ts = crate::local_time::format_local_rfc3339_millis(crate::now_unix_ms());
            let line = format!("{ts} {:>5} {target}: {formatted}\n", level.as_str());
            if let Some(tx) = &self.file_tx {
                let _ = tx.try_send(LogCommand::Write(line.as_bytes().to_vec()));
            }
            if self.also_stderr {
                let _ = io::stderr().write_all(line.as_bytes());
            }
        }
        if write_bridge
            && !formatted.is_empty()
            && let Some(sink) = runtime_sink_slot()
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .clone()
            && IN_RUNTIME_LOG_BRIDGE.with(|f| !f.replace(true))
        {
            struct Reset;
            impl Drop for Reset {
                fn drop(&mut self) {
                    IN_RUNTIME_LOG_BRIDGE.with(|f| f.set(false));
                }
            }
            let _reset = Reset;
            let level_str = match level {
                Level::ERROR => "error",
                Level::WARN => "warn",
                _ => "info",
            };
            sink(level_str, target, &formatted);
        }
    }

    fn max_level_hint(&self) -> Option<tracing::metadata::LevelFilter> {
        Some(self.filter.max_level_hint().max(Level::INFO).into())
    }
}

fn current_local_date() -> String {
    crate::local_time::local_ymd_string(crate::now_unix_secs())
}

fn log_filename(prefix: &str, local_date: &str) -> String {
    format!("{prefix}.{local_date}.log")
}

fn is_dated_log_for_prefix(file_name: &str, prefix: &str) -> bool {
    let Some(date) = file_name
        .strip_prefix(prefix)
        .and_then(|s| s.strip_prefix('.'))
        .and_then(|s| s.strip_suffix(".log"))
    else {
        return false;
    };
    let b = date.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

fn open_append(logs_dir: &Path, prefix: &str, date: &str) -> io::Result<BufWriter<File>> {
    Ok(BufWriter::new(
        OpenOptions::new()
            .create(true)
            .append(true)
            .open(logs_dir.join(log_filename(prefix, date)))?,
    ))
}

fn prune_old_log_files(logs_dir: &Path, prefix: &str, max_files: usize) {
    if max_files == 0 {
        return;
    }
    let mut matched: Vec<(String, PathBuf)> = fs::read_dir(logs_dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let ft = e.file_type().ok()?;
            let name = e.file_name().to_string_lossy().into_owned();
            (!ft.is_symlink() && ft.is_file() && is_dated_log_for_prefix(&name, prefix))
                .then(|| (name, e.path()))
        })
        .collect();
    if matched.len() <= max_files {
        return;
    }
    matched.sort_by(|a, b| a.0.cmp(&b.0));
    let remove_count = matched.len() - max_files;
    for (_, old_path) in matched.into_iter().take(remove_count) {
        let _ = fs::remove_file(old_path);
    }
}

struct RollingWriter {
    logs_dir: PathBuf,
    prefix: String,
    max_files: usize,
    current_date: String,
    writer: BufWriter<File>,
}

impl RollingWriter {
    fn open(logs_dir: &Path, prefix: &str, max_files: usize, date: &str) -> io::Result<Self> {
        fs::create_dir_all(logs_dir)?;
        let _ = crate::dirs::restrict_dir(logs_dir);
        let writer = open_append(logs_dir, prefix, date)?;
        prune_old_log_files(logs_dir, prefix, max_files);
        Ok(Self {
            logs_dir: logs_dir.to_path_buf(),
            prefix: prefix.to_string(),
            max_files,
            current_date: date.to_string(),
            writer,
        })
    }

    fn write_entry(&mut self, date: &str, bytes: &[u8]) {
        if date != self.current_date {
            let _ = self.writer.flush();
            if let Ok(writer) = open_append(&self.logs_dir, &self.prefix, date) {
                self.writer = writer;
                self.current_date = date.to_string();
                prune_old_log_files(&self.logs_dir, &self.prefix, self.max_files);
            }
        }
        let _ = self.writer.write_all(bytes);
    }
}

fn spawn_rolling_writer(
    logs_dir: &Path,
    prefix: &str,
    max_files: usize,
) -> io::Result<(SyncSender<LogCommand>, WorkerGuard)> {
    let mut state = RollingWriter::open(logs_dir, prefix, max_files, &current_local_date())?;
    let (tx, rx) = sync_channel::<LogCommand>(LOG_CHANNEL_CAP);
    let handle = thread::Builder::new()
        .name(format!("zenpie-log-{prefix}"))
        .spawn(move || {
            while let Ok(LogCommand::Write(bytes)) = rx.recv() {
                state.write_entry(&current_local_date(), &bytes);
                let mut stop = false;
                while let Ok(next) = rx.try_recv() {
                    match next {
                        LogCommand::Write(more) => state.write_entry(&current_local_date(), &more),
                        LogCommand::Shutdown => {
                            stop = true;
                            break;
                        }
                    }
                }
                let _ = state.writer.flush();
                if stop {
                    return;
                }
            }
            let _ = state.writer.flush();
        })?;
    Ok((
        tx.clone(),
        WorkerGuard {
            tx,
            handle: Some(handle),
        },
    ))
}

fn install_subscriber(file_tx: Option<SyncSender<LogCommand>>, also_stderr: bool) -> bool {
    let ok = tracing::subscriber::set_global_default(ZenpieSubscriber {
        filter: default_log_targets(),
        file_tx,
        also_stderr,
    })
    .is_ok();
    if ok {
        BRIDGE_LAYER_INSTALLED.store(true, Ordering::Release);
    }
    ok
}

pub fn init_bridge_logging(also_stderr: bool) -> LogGuard {
    install_subscriber(None, also_stderr);
    LogGuard {
        _guard: None,
        file_enabled: false,
    }
}

#[must_use]
pub fn init_file_logging(logs_dir: &Path, prefix: &str, also_stderr: bool) -> LogGuard {
    match spawn_rolling_writer(logs_dir, prefix, DEFAULT_MAX_LOG_FILES) {
        Ok((tx, guard)) => {
            let ok = install_subscriber(Some(tx), also_stderr);
            LogGuard {
                _guard: ok.then_some(guard),
                file_enabled: ok,
            }
        }
        Err(_) => init_bridge_logging(also_stderr),
    }
}

fn truncate_log_in_place(path: &Path) -> io::Result<()> {
    OpenOptions::new().write(true).open(path)?.set_len(0)
}

fn log_entries(logs_dir: &Path) -> io::Result<Vec<(String, PathBuf, fs::DirEntry)>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(logs_dir)?.flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() || !ft.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".log") || name.ends_with(".jsonl") {
            out.push((name, entry.path(), entry));
        }
    }
    Ok(out)
}

fn entry_metadata(path: &Path, entry: &fs::DirEntry) -> io::Result<fs::Metadata> {
    File::open(path)
        .and_then(|f| f.metadata())
        .or_else(|_| entry.metadata())
}

pub fn clear_log_files(logs_dir: &Path) -> io::Result<ClearLogsSummary> {
    let mut summary = ClearLogsSummary::default();
    if !logs_dir.exists() {
        return Ok(summary);
    }
    let active_gui_log = log_filename("zenpie-gui", &current_local_date());
    for (name, path, entry) in log_entries(logs_dir)? {
        let size = entry_metadata(&path, &entry).map_or(0, |m| m.len());
        let removed = name != "zenpie-boot.log"
            && name != active_gui_log
            && match fs::remove_file(&path) {
                Ok(()) => true,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => false,
            };
        if removed {
            summary.removed_files += 1;
            summary.freed_bytes = summary.freed_bytes.saturating_add(size);
        } else if size > 0 && truncate_log_in_place(&path).is_ok() {
            summary.truncated_files += 1;
            summary.freed_bytes = summary.freed_bytes.saturating_add(size);
        }
    }
    Ok(summary)
}

#[must_use]
pub fn list_log_files(logs_dir: &Path) -> Vec<LogFileEntry> {
    let Ok(entries) = log_entries(logs_dir) else {
        return Vec::new();
    };
    let mut files: Vec<LogFileEntry> = entries
        .into_iter()
        .filter_map(|(name, path, entry)| {
            let meta = entry_metadata(&path, &entry).ok()?;
            let modified_at = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs());
            Some(LogFileEntry {
                name,
                path,
                size_bytes: meta.len(),
                modified_at,
            })
        })
        .collect();
    files.sort_by(|a, b| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| b.name.cmp(&a.name))
    });
    files
}

pub fn read_log_tail(logs_dir: &Path, path: &Path, max_lines: usize) -> io::Result<String> {
    if path.as_os_str().is_empty() || path.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "日志路径包含非法穿越段或为空",
        ));
    }
    let candidate = if path.is_absolute() {
        path.to_path_buf()
    } else {
        logs_dir.join(path)
    };
    let sym_meta = fs::symlink_metadata(&candidate)?;
    if sym_meta.file_type().is_symlink() || !sym_meta.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "仅允许读取日志目录内的普通日志文件",
        ));
    }
    let canon_dir = crate::canonicalize_clean(logs_dir)?;
    let canon_target = crate::canonicalize_clean(&candidate)?;
    if !canon_target.starts_with(&canon_dir) || canon_target == canon_dir {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "日志路径超出允许的日志目录范围",
        ));
    }
    if max_lines == 0 {
        return Ok(String::new());
    }
    let mut file = File::open(&canon_target)?;
    let file_len = file.metadata()?.len();
    let window =
        (max_lines.saturating_mul(2048) as u64).clamp(MIN_TAIL_READ_BYTES, MAX_TAIL_READ_BYTES);
    let truncated = file_len > window;
    if truncated {
        file.seek(SeekFrom::Start(file_len - window))?;
    }
    let mut raw = Vec::new();
    file.read_to_end(&mut raw)?;
    let text = String::from_utf8_lossy(&raw);
    let body = if truncated {
        text.split_once('\n')
            .map_or_else(|| text.as_ref(), |(_, rest)| rest)
    } else {
        text.as_ref()
    };
    let all_lines: Vec<&str> = body.lines().collect();
    let start = all_lines.len().saturating_sub(max_lines);
    Ok(all_lines[start..].join("\n"))
}
