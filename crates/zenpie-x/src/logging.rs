//! 按日轮转的持久化诊断日志与设置页日志查看辅助（纯 Rust、纯 `std` 滚动写线程、零 C 依赖）。
//!
//! 统一供 `zenpie serve`（`zenpie-gateway.YYYY-MM-DD.log`）与 `zenpie --gui`（`zenpie-gui.YYYY-MM-DD.log`）使用：
//! - 通过纯 `std::sync::mpsc::sync_channel` 有界后台线程异步非阻塞写入 `~/.zenpie/logs/<prefix>.YYYY-MM-DD.log`，
//!   按 UTC 日期跨天自动轮转并保留最近 7 个同前缀 `.log` 文件；
//! - 落盘文本禁用 ANSI 转义序列，通过 `ZENPIE_LOG`（默认 `info`，基于零正则 `filter::Targets`）控制过滤级别；
//! - 内置轻量 [`RuntimeLogBridgeLayer`]，可将网关运行期 `INFO` / `WARN` / `ERROR` 事件实时转发至结构化日志汇；
//! - 借助 `tracing-subscriber` 启用的 `tracing-log` 桥接，自动捕获 `gpui` / `keyring` 等 `log::*` 事件；
//! - 目录不可写时静默降级，绝不因日志初始化失败阻塞主进程启动。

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
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::{Context, Layer};
use tracing_subscriber::prelude::*;

/// 默认保留的每日滚动日志文件数量（7 天）。
pub const DEFAULT_MAX_LOG_FILES: usize = 7;

/// 有界后台日志队列容量（超出时丢弃新行，绝不阻塞业务或 UI 线程）。
const LOG_CHANNEL_CAP: usize = 4096;
/// 每日秒数（UTC 日期换算）。
const SECS_PER_DAY: u64 = 86_400;
/// 尾部读取的单次字节硬上限（4 MiB），防止读取超大日志文件耗尽内存。
const MAX_TAIL_READ_BYTES: u64 = 4 * 1024 * 1024;
/// 尾部读取的最小窗口（64 KiB）。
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

/// 非阻塞文件日志后台写线程守卫。
///
/// 调用方必须在 `main`（或长驻入口）中持有至进程退出；Drop 时会自动刷出最后一批缓冲日志。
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
    /// 文件日志 appender 是否已成功初始化并启用。
    #[must_use]
    pub fn is_file_enabled(&self) -> bool {
        self.file_enabled
    }
}

/// 日志目录中的单个日志文件条目（供桌面端设置页列表展示）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogFileEntry {
    /// 文件名（仅文件名，不含目录路径）。
    pub name: String,
    /// 文件完整路径。
    pub path: PathBuf,
    /// 文件大小（字节）。
    pub size_bytes: u64,
    /// 最近修改时间（Unix 秒）。
    pub modified_at: u64,
}

/// 运行期日志桥接回调：参数依次为 `(level, target, message)`。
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

fn global_runtime_log_sink() -> Option<RuntimeLogCallback> {
    runtime_sink_slot()
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

/// 注册或清除全局运行期 `tracing` 日志转发回调（供网关启动后挂接 `PersistentLogSink`）。
pub fn set_runtime_log_sink(sink: Option<RuntimeLogCallback>) {
    let has = sink.is_some();
    *runtime_sink_slot()
        .write()
        .unwrap_or_else(PoisonError::into_inner) = sink;
    HAS_RUNTIME_LOG_SINK.store(has, Ordering::Release);
}

/// 全局 `tracing` 订阅器是否已安装 [`RuntimeLogBridgeLayer`] 且当前已挂接转发回调。
#[must_use]
pub fn is_runtime_log_bridge_active() -> bool {
    BRIDGE_LAYER_INSTALLED.load(Ordering::Acquire) && HAS_RUNTIME_LOG_SINK.load(Ordering::Acquire)
}

/// 将 `INFO` / `WARN` / `ERROR` 级别 `tracing` 事件转发至结构化日志汇的轻量 `Layer`。
///
/// - 自动忽略 `DEBUG` / `TRACE` 以及 Wasm 插件 `host::log`（`zenpie_host::wasm::imports` 已直写 `LogSink`）；
/// - 线程局部防重入守卫确保回调内部再次触发 `tracing` 时绝不递归死锁或无限重入。
#[derive(Clone, Default)]
pub struct RuntimeLogBridgeLayer {
    local_sink: Option<RuntimeLogCallback>,
}

impl fmt::Debug for RuntimeLogBridgeLayer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeLogBridgeLayer")
            .field("has_local_sink", &self.local_sink.is_some())
            .finish()
    }
}

impl RuntimeLogBridgeLayer {
    /// 构造读取全局 [`set_runtime_log_sink`] 槽位的桥接层（由 [`init_file_logging`] 自动挂载）。
    #[must_use]
    pub fn global() -> Self {
        Self { local_sink: None }
    }

    /// 构造绑定固定回调的桥接层（适用于局部 `tracing::subscriber::with_default` 隔离测试）。
    #[must_use]
    pub fn with_sink(sink: RuntimeLogCallback) -> Self {
        Self {
            local_sink: Some(sink),
        }
    }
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

    fn format_fields(fields: &[(String, String)]) -> String {
        let mut out = String::new();
        for (idx, (k, v)) in fields.iter().enumerate() {
            if idx > 0 {
                out.push_str(", ");
            }
            out.push_str(k);
            out.push('=');
            out.push_str(v);
        }
        out
    }

    fn finish(self) -> String {
        match (self.message, self.fields.is_empty()) {
            (Some(msg), true) => msg,
            (Some(msg), false) => format!("{msg} ({})", Self::format_fields(&self.fields)),
            (None, true) => String::new(),
            (None, false) => Self::format_fields(&self.fields),
        }
    }
}

macro_rules! impl_record_to_string {
    ($($method:ident : $ty:ty),+ $(,)?) => {
        $(
            fn $method(&mut self, field: &Field, value: $ty) {
                self.push_kv(field, value.to_string());
            }
        )+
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

impl<S> Layer<S> for RuntimeLogBridgeLayer
where
    S: tracing::Subscriber,
{
    fn on_event(&self, event: &tracing::Event<'_>, _ctx: Context<'_, S>) {
        let level_str = match *event.metadata().level() {
            tracing::Level::ERROR => "error",
            tracing::Level::WARN => "warn",
            tracing::Level::INFO => "info",
            _ => return,
        };
        let target = event.metadata().target();
        if target == "zenpie_host::wasm::imports" {
            return;
        }
        let sink = match &self.local_sink {
            Some(s) => Arc::clone(s),
            None => {
                if !HAS_RUNTIME_LOG_SINK.load(Ordering::Acquire) {
                    return;
                }
                let Some(s) = global_runtime_log_sink() else {
                    return;
                };
                s
            }
        };
        let entered = IN_RUNTIME_LOG_BRIDGE.with(|flag| {
            if flag.get() {
                false
            } else {
                flag.set(true);
                true
            }
        });
        if !entered {
            return;
        }
        struct ReentrancyReset;
        impl Drop for ReentrancyReset {
            fn drop(&mut self) {
                IN_RUNTIME_LOG_BRIDGE.with(|flag| flag.set(false));
            }
        }
        let _reset = ReentrancyReset;

        let mut visitor = EventFieldVisitor::default();
        event.record(&mut visitor);
        let formatted = visitor.finish();
        if !formatted.is_empty() {
            sink(level_str, target, &formatted);
        }
    }
}

/// 将自 `1970-01-01` 起的 UTC 天数换算为公历 `(year, month, day)`（Howard Hinnant 算法）。
fn utc_ymd_from_days(days: u64) -> (u32, u32, u32) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    (year as u32, month as u32, day as u32)
}

fn format_utc_date(days: u64) -> String {
    let (year, month, day) = utc_ymd_from_days(days);
    format!("{year:04}-{month:02}-{day:02}")
}

fn current_utc_day() -> u64 {
    crate::now_unix_secs() / SECS_PER_DAY
}

fn log_filename(prefix: &str, utc_day: u64) -> String {
    format!("{prefix}.{}.log", format_utc_date(utc_day))
}

fn is_dated_log_for_prefix(file_name: &str, prefix: &str) -> bool {
    let Some(rest) = file_name
        .strip_prefix(prefix)
        .and_then(|s| s.strip_prefix('.'))
    else {
        return false;
    };
    let Some(date) = rest.strip_suffix(".log") else {
        return false;
    };
    let bytes = date.as_bytes();
    bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes
            .iter()
            .enumerate()
            .all(|(i, b)| i == 4 || i == 7 || b.is_ascii_digit())
}

fn prune_old_log_files(logs_dir: &Path, prefix: &str, max_files: usize) {
    if max_files == 0 {
        return;
    }
    let Ok(entries) = fs::read_dir(logs_dir) else {
        return;
    };
    let mut matched: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let ft = entry.file_type().ok()?;
            if ft.is_symlink() || !ft.is_file() {
                return None;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            is_dated_log_for_prefix(&name, prefix).then(|| (name, entry.path()))
        })
        .collect();
    if matched.len() <= max_files {
        return;
    }
    // `<prefix>.YYYY-MM-DD.log` 字典序与日期先后严格一致，删除最旧的超出文件。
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
    current_day: u64,
    writer: BufWriter<File>,
}

impl RollingWriter {
    fn open(logs_dir: &Path, prefix: &str, max_files: usize, day: u64) -> io::Result<Self> {
        fs::create_dir_all(logs_dir)?;
        let _ = crate::dirs::restrict_dir(logs_dir);
        let path = logs_dir.join(log_filename(prefix, day));
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        prune_old_log_files(logs_dir, prefix, max_files);
        Ok(Self {
            logs_dir: logs_dir.to_path_buf(),
            prefix: prefix.to_string(),
            max_files,
            current_day: day,
            writer: BufWriter::new(file),
        })
    }

    fn rotate_to_day(&mut self, day: u64) {
        if day == self.current_day {
            return;
        }
        let _ = self.writer.flush();
        let next_path = self.logs_dir.join(log_filename(&self.prefix, day));
        if let Ok(file) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&next_path)
        {
            self.writer = BufWriter::new(file);
            self.current_day = day;
            prune_old_log_files(&self.logs_dir, &self.prefix, self.max_files);
        }
    }

    fn write_entry(&mut self, day: u64, bytes: &[u8]) {
        self.rotate_to_day(day);
        let _ = self.writer.write_all(bytes);
    }

    fn flush(&mut self) {
        let _ = self.writer.flush();
    }
}

#[derive(Clone)]
struct NonBlockingMakeWriter {
    tx: SyncSender<LogCommand>,
}

struct EventLineWriter {
    tx: SyncSender<LogCommand>,
    buf: Vec<u8>,
}

impl Write for EventLineWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for EventLineWriter {
    fn drop(&mut self) {
        if !self.buf.is_empty() {
            let _ = self
                .tx
                .try_send(LogCommand::Write(std::mem::take(&mut self.buf)));
        }
    }
}

impl<'a> MakeWriter<'a> for NonBlockingMakeWriter {
    type Writer = EventLineWriter;

    fn make_writer(&'a self) -> Self::Writer {
        EventLineWriter {
            tx: self.tx.clone(),
            buf: Vec::with_capacity(256),
        }
    }
}

fn spawn_rolling_writer(
    logs_dir: &Path,
    prefix: &str,
    max_files: usize,
) -> io::Result<(NonBlockingMakeWriter, WorkerGuard)> {
    let mut state = RollingWriter::open(logs_dir, prefix, max_files, current_utc_day())?;
    let (tx, rx) = sync_channel::<LogCommand>(LOG_CHANNEL_CAP);
    let handle = thread::Builder::new()
        .name(format!("zenpie-log-{prefix}"))
        .spawn(move || {
            while let Ok(cmd) = rx.recv() {
                match cmd {
                    LogCommand::Write(bytes) => {
                        state.write_entry(current_utc_day(), &bytes);
                        while let Ok(next) = rx.try_recv() {
                            match next {
                                LogCommand::Write(more) => {
                                    state.write_entry(current_utc_day(), &more);
                                }
                                LogCommand::Shutdown => {
                                    state.flush();
                                    return;
                                }
                            }
                        }
                        state.flush();
                    }
                    LogCommand::Shutdown => {
                        state.flush();
                        return;
                    }
                }
            }
            state.flush();
        })?;
    Ok((
        NonBlockingMakeWriter { tx: tx.clone() },
        WorkerGuard {
            tx,
            handle: Some(handle),
        },
    ))
}

/// 解析 `ZENPIE_LOG` 风格过滤串（如 `"warn"`、`"info,zenpie_gateway=debug"`），
/// 空串或包含非法指令时返回 `None` 以便回退默认 `info`。
fn parse_log_targets(spec: &str) -> Option<Targets> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut targets = Targets::new().with_default(LevelFilter::ERROR);
    let mut has_directive = false;
    for raw_part in trimmed.split(',') {
        let part = raw_part.trim();
        if part.is_empty() {
            continue;
        }
        if part.contains(['[', ']']) {
            return None;
        }
        if let Some((raw_target, raw_level)) = part.split_once('=') {
            if raw_level.contains('=') {
                return None;
            }
            let target = raw_target.trim();
            let level = raw_level.trim().parse::<LevelFilter>().ok()?;
            targets = if target.is_empty() {
                targets.with_default(level)
            } else {
                if !is_valid_target_path(target) {
                    return None;
                }
                targets.with_target(target, level)
            };
        } else if let Ok(level) = part.parse::<LevelFilter>() {
            targets = targets.with_default(level);
        } else if is_valid_target_path(part) {
            targets = targets.with_target(part, LevelFilter::TRACE);
        } else {
            return None;
        }
        has_directive = true;
    }
    has_directive.then_some(targets)
}

fn is_valid_target_path(target: &str) -> bool {
    !target.is_empty()
        && target
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b':' | b'-' | b'.'))
}

fn default_log_targets() -> Targets {
    std::env::var("ZENPIE_LOG")
        .ok()
        .and_then(|v| parse_log_targets(&v))
        .unwrap_or_else(|| Targets::new().with_default(LevelFilter::INFO))
}

/// 初始化按日滚动的全局 `tracing` 持久化文件日志（自动桥接 `log::*` 事件）。
///
/// - `logs_dir`：日志目录（通常为 `&dirs.logs`）；
/// - `prefix`：文件名前缀（如 `"zenpie-gateway"` 或 `"zenpie-gui"`），生成 `<prefix>.YYYY-MM-DD.log`；
/// - `also_stderr`：是否同时输出到 `stderr`（CLI / 开发模式为 `true`）。
///
/// 若 `logs_dir` 不可创建或不可写，静默降级为仅 `stderr`（当 `also_stderr == true`）或空操作，绝不 panic。
#[must_use]
pub fn init_file_logging(logs_dir: &Path, prefix: &str, also_stderr: bool) -> LogGuard {
    let filter = default_log_targets();
    match spawn_rolling_writer(logs_dir, prefix, DEFAULT_MAX_LOG_FILES) {
        Ok((non_blocking, guard)) => {
            let file_layer = tracing_subscriber::fmt::layer()
                .with_writer(non_blocking)
                .with_ansi(false)
                .with_target(true)
                .with_filter(filter.clone());
            let stderr_layer = also_stderr.then(|| {
                tracing_subscriber::fmt::layer()
                    .with_writer(std::io::stderr)
                    .with_ansi(false)
                    .with_target(true)
                    .with_filter(filter)
            });
            let bridge_layer = RuntimeLogBridgeLayer::global().with_filter(LevelFilter::INFO);
            let init_ok = tracing_subscriber::registry()
                .with(file_layer)
                .with(stderr_layer)
                .with(bridge_layer)
                .try_init()
                .is_ok();
            if init_ok {
                BRIDGE_LAYER_INSTALLED.store(true, Ordering::Release);
            }
            LogGuard {
                _guard: init_ok.then_some(guard),
                file_enabled: init_ok,
            }
        }
        Err(_) => {
            let stderr_layer = also_stderr.then(|| {
                tracing_subscriber::fmt::layer()
                    .with_writer(std::io::stderr)
                    .with_ansi(false)
                    .with_target(true)
                    .with_filter(filter)
            });
            let bridge_layer = RuntimeLogBridgeLayer::global().with_filter(LevelFilter::INFO);
            let init_ok = tracing_subscriber::registry()
                .with(stderr_layer)
                .with(bridge_layer)
                .try_init()
                .is_ok();
            if init_ok {
                BRIDGE_LAYER_INSTALLED.store(true, Ordering::Release);
            }
            LogGuard {
                _guard: None,
                file_enabled: false,
            }
        }
    }
}

/// 列出 `logs_dir` 下的所有诊断/审计日志文件（`.log` 与 `.jsonl`，忽略符号链接），按最近修改时间倒序排列。
#[must_use]
pub fn list_log_files(logs_dir: &Path) -> Vec<LogFileEntry> {
    let Ok(entries) = fs::read_dir(logs_dir) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() || !ft.is_file() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        if !(name.ends_with(".log") || name.ends_with(".jsonl")) {
            continue;
        }
        let path = entry.path();
        // Windows 下 `DirEntry::metadata` 来自目录项缓存，对正在写入的活动日志文件常滞后返回 0 字节；
        // 优先经打开句柄读取实时元数据，失败再回退 `entry.metadata()`。
        let Ok(meta) = File::open(&path)
            .and_then(|f| f.metadata())
            .or_else(|_| entry.metadata())
        else {
            continue;
        };
        let modified_at = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        files.push(LogFileEntry {
            name,
            path,
            size_bytes: meta.len(),
            modified_at,
        });
    }
    files.sort_by(|a, b| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| b.name.cmp(&a.name))
    });
    files
}

/// 在严格目录禁闭校验下读取日志文件的最后 `max_lines` 行。
///
/// - `logs_dir`：允许读取的唯一日志根目录；
/// - `path`：可传位于 `logs_dir` 内的文件名（相对路径）或完整路径；
/// - 任何路径穿越（`..`）、符号链接、非普通文件或规范化后越出 `logs_dir` 的路径均返回 `PermissionDenied`。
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

    // 先检查符号链接元数据，拒绝符号链接跳出日志目录
    let sym_meta = fs::symlink_metadata(&candidate)?;
    if sym_meta.file_type().is_symlink() || !sym_meta.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "仅允许读取日志目录内的普通日志文件",
        ));
    }

    let canon_dir = dunce::canonicalize(logs_dir)?;
    let canon_target = dunce::canonicalize(&candidate)?;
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
            .map_or(text.as_ref(), |(_, rest)| rest)
    } else {
        text.as_ref()
    };

    let all_lines: Vec<&str> = body.lines().collect();
    let start = all_lines.len().saturating_sub(max_lines);
    Ok(all_lines[start..].join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_rolling_log_lists_and_reads_tail() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let logs_dir = tmp.path().join("logs");

        let (non_blocking, guard) =
            spawn_rolling_writer(&logs_dir, "zenpie-gateway", DEFAULT_MAX_LOG_FILES)
                .expect("rolling writer");
        let subscriber = tracing_subscriber::registry()
            .with(Targets::new().with_default(LevelFilter::INFO))
            .with(
                tracing_subscriber::fmt::layer()
                    .with_writer(non_blocking)
                    .with_ansi(false)
                    .with_target(true),
            );
        tracing::subscriber::with_default(subscriber, || {
            tracing::debug!(target: "zenpie::test", "hidden-debug");
            tracing::info!(target: "zenpie::test", "line-one");
            tracing::warn!(target: "zenpie::test", "line-two");
            tracing::error!(target: "zenpie::test", "line-three");
        });
        drop(guard);

        let files = list_log_files(&logs_dir);
        assert_eq!(files.len(), 1, "应生成一个每日滚动日志文件");
        assert!(files[0].name.starts_with("zenpie-gateway."));
        assert!(files[0].name.ends_with(".log"));
        assert!(files[0].size_bytes > 0);

        let tail_by_name =
            read_log_tail(&logs_dir, Path::new(&files[0].name), 2).expect("tail by name");
        let tail_lines: Vec<&str> = tail_by_name.lines().collect();
        assert_eq!(tail_lines.len(), 2);
        assert!(tail_lines[0].contains("line-two"));
        assert!(tail_lines[1].contains("line-three"));
        assert!(
            !tail_by_name.contains('\x1b'),
            "落盘日志不得包含 ANSI 转义序列"
        );

        let tail_by_abs = read_log_tail(&logs_dir, &files[0].path, 1).expect("tail by abs");
        assert!(tail_by_abs.contains("line-three"));
    }

    #[test]
    fn daily_rotation_and_retention_keeps_seven_files_and_ignores_other_logs() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let logs_dir = tmp.path().join("logs");
        fs::create_dir_all(&logs_dir).expect("mkdir");
        // 其他前缀与 jsonl 审计日志绝不能被误删
        fs::write(logs_dir.join("zenpie-gui.1970-01-01.log"), b"gui\n").expect("gui log");
        fs::write(logs_dir.join("zenpie-1970-01-01.jsonl"), b"{}\n").expect("jsonl log");

        let mut writer = RollingWriter::open(&logs_dir, "zenpie-gateway", 7, 0).expect("open");
        for day in 0u64..10 {
            writer.write_entry(day, format!("day-{day}\n").as_bytes());
        }
        writer.flush();
        drop(writer);

        assert!(logs_dir.join("zenpie-gui.1970-01-01.log").is_file());
        assert!(logs_dir.join("zenpie-1970-01-01.jsonl").is_file());

        let mut gw_files: Vec<String> = fs::read_dir(&logs_dir)
            .expect("read_dir")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| is_dated_log_for_prefix(n, "zenpie-gateway"))
            .collect();
        gw_files.sort();
        assert_eq!(gw_files.len(), 7);
        assert_eq!(gw_files[0], "zenpie-gateway.1970-01-04.log");
        assert_eq!(gw_files[6], "zenpie-gateway.1970-01-10.log");
    }

    #[test]
    fn utc_date_and_target_filter_parsing_cover_edge_cases() {
        assert_eq!(format_utc_date(0), "1970-01-01");
        assert_eq!(format_utc_date(11_016), "2000-02-29");
        assert_eq!(format_utc_date(19_782), "2024-02-29");
        assert_eq!(format_utc_date(19_783), "2024-03-01");

        assert!(parse_log_targets("").is_none());
        assert!(parse_log_targets("   ").is_none());
        assert!(parse_log_targets("zenpie[span]=debug").is_none());
        assert!(parse_log_targets("zenpie=notalevel").is_none());

        let filter = parse_log_targets(" warn , zenpie::quiet=off , zenpie::verbose=debug ")
            .expect("valid targets");
        let captured = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let cb_captured = Arc::clone(&captured);
        let sink: RuntimeLogCallback = Arc::new(move |_lvl, target, msg| {
            cb_captured
                .lock()
                .expect("lock")
                .push(format!("{target}:{msg}"));
        });
        let sub = tracing_subscriber::registry()
            .with(filter)
            .with(RuntimeLogBridgeLayer::with_sink(sink));
        tracing::subscriber::with_default(sub, || {
            tracing::info!(target: "zenpie::other", "suppressed-by-warn");
            tracing::warn!(target: "zenpie::other", "kept-warn");
            tracing::error!(target: "zenpie::quiet", "suppressed-by-off");
            tracing::info!(target: "zenpie::verbose", "kept-info-under-debug");
        });
        let rows = captured.lock().expect("lock").clone();
        assert_eq!(
            rows,
            vec![
                "zenpie::other:kept-warn",
                "zenpie::verbose:kept-info-under-debug"
            ]
        );
    }

    #[test]
    fn read_log_tail_enforces_path_confinement() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let logs_dir = tmp.path().join("logs");
        fs::create_dir_all(&logs_dir).expect("mkdir logs");
        let secret = tmp.path().join("secret.log");
        fs::write(&secret, "top-secret\n").expect("write secret");
        let inside = logs_dir.join("app.log");
        fs::write(&inside, "a\nb\nc\n").expect("write inside");

        let err_parent =
            read_log_tail(&logs_dir, Path::new("../secret.log"), 10).expect_err("reject ..");
        assert_eq!(err_parent.kind(), io::ErrorKind::PermissionDenied);

        let err_outside = read_log_tail(&logs_dir, &secret, 10).expect_err("reject outside abs");
        assert_eq!(err_outside.kind(), io::ErrorKind::PermissionDenied);

        let err_dir = read_log_tail(&logs_dir, &logs_dir, 10).expect_err("reject dir");
        assert_eq!(err_dir.kind(), io::ErrorKind::PermissionDenied);

        assert_eq!(
            read_log_tail(&logs_dir, Path::new("app.log"), 2).expect("ok"),
            "b\nc"
        );
        assert_eq!(
            read_log_tail(&logs_dir, Path::new("app.log"), 0).expect("zero"),
            ""
        );
    }

    #[test]
    fn unwritable_logs_dir_falls_back_gracefully_without_panicking() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let blocker = tmp.path().join("not-a-dir");
        fs::write(&blocker, b"occupied").expect("write blocker");

        let guard = init_file_logging(&blocker, "zenpie-gateway", false);
        assert!(!guard.is_file_enabled());
    }

    #[test]
    fn runtime_log_bridge_layer_filters_formats_and_guards_reentrancy() {
        use std::sync::Mutex;

        let captured: Arc<Mutex<Vec<(String, String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let captured_cb = Arc::clone(&captured);
        let sink: RuntimeLogCallback = Arc::new(move |level, target, msg| {
            captured_cb.lock().expect("lock").push((
                level.to_string(),
                target.to_string(),
                msg.to_string(),
            ));
            tracing::warn!(target: "zenpie::reentrant", "nested log inside callback");
        });

        let subscriber = tracing_subscriber::registry()
            .with(Targets::new().with_default(LevelFilter::TRACE))
            .with(RuntimeLogBridgeLayer::with_sink(sink));

        tracing::subscriber::with_default(subscriber, || {
            tracing::trace!(target: "zenpie::test", "ignored trace");
            tracing::debug!(target: "zenpie::test", "ignored debug");
            tracing::info!(
                target: "zenpie_host::wasm::imports",
                plugin = "demo",
                "wasm host::log already routed to LogSink"
            );
            tracing::info!(target: "zenpie::boot", port = 3626u16, "gateway ready");
            tracing::warn!(target: "zenpie::net", "proxy degraded");
            tracing::error!(target: "zenpie::plugin", plugin = "tool-x", "load failed");
        });

        let rows = captured.lock().expect("lock").clone();
        assert_eq!(
            rows.len(),
            3,
            "only info/warn/error non-wasm-import events should bridge"
        );
        assert_eq!(rows[0].0, "info");
        assert_eq!(rows[0].1, "zenpie::boot");
        assert_eq!(rows[0].2, "gateway ready (port=3626)");
        assert_eq!(
            rows[1],
            ("warn".into(), "zenpie::net".into(), "proxy degraded".into())
        );
        assert_eq!(rows[2].0, "error");
        assert_eq!(rows[2].1, "zenpie::plugin");
        assert_eq!(rows[2].2, "load failed (plugin=tool-x)");
    }

    #[test]
    fn per_layer_warn_filter_keeps_runtime_bridge_info_events() {
        use std::sync::Mutex;

        let captured: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let captured_cb = Arc::clone(&captured);
        let sink: RuntimeLogCallback = Arc::new(move |level, _target, msg| {
            captured_cb
                .lock()
                .expect("lock")
                .push(format!("{level}:{msg}"));
        });

        let warn_filter = parse_log_targets("warn").expect("parse warn");
        let fmt_buf: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
        let fmt_buf_writer = Arc::clone(&fmt_buf);
        let fmt_layer = tracing_subscriber::fmt::layer()
            .with_writer(move || {
                struct VecWriter(Arc<Mutex<Vec<u8>>>);
                impl Write for VecWriter {
                    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                        self.0.lock().expect("lock").extend_from_slice(buf);
                        Ok(buf.len())
                    }
                    fn flush(&mut self) -> io::Result<()> {
                        Ok(())
                    }
                }
                VecWriter(Arc::clone(&fmt_buf_writer))
            })
            .with_ansi(false)
            .with_filter(warn_filter);
        let bridge = RuntimeLogBridgeLayer::with_sink(sink).with_filter(LevelFilter::INFO);
        let subscriber = tracing_subscriber::registry().with(fmt_layer).with(bridge);

        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(target: "gateway", "zenpie 网关已启动");
            tracing::warn!(target: "gateway", "upstream slow");
        });

        let bridged = captured.lock().expect("lock").clone();
        assert_eq!(
            bridged,
            vec!["info:zenpie 网关已启动", "warn:upstream slow"]
        );
        let plain = String::from_utf8(fmt_buf.lock().expect("lock").clone()).expect("utf8");
        assert!(!plain.contains("zenpie 网关已启动"));
        assert!(plain.contains("upstream slow"));
    }
}
