//! 按日轮转的持久化诊断日志与设置页日志查看辅助（纯 Rust、零 C 依赖）。
//!
//! 统一供 `zenpied`（`zenpied-runtime.YYYY-MM-DD.log`）与 `zenpie-desktop`（`zenpie-desktop.YYYY-MM-DD.log`）使用：
//! - 通过 `tracing-appender` 异步非阻塞写入 `~/.zenpie/logs/<prefix>.YYYY-MM-DD.log`，保留最近 7 个文件；
//! - `with_ansi(false)` 保证落盘文本干净可读，通过 `ZENPIE_LOG`（默认 `info`）控制过滤级别；
//! - 借助 `tracing-subscriber` 默认启用的 `tracing-log` 桥接，自动捕获 `gpui` / `keyring` 等 `log::*` 事件；
//! - 目录不可写时静默降级，绝不因日志初始化失败阻塞主进程启动。

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::EnvFilter;
use tracing_subscriber::prelude::*;

/// 默认保留的每日滚动日志文件数量（7 天）。
pub const DEFAULT_MAX_LOG_FILES: usize = 7;

/// 尾部读取的单次字节硬上限（4 MiB），防止读取超大日志文件耗尽内存。
const MAX_TAIL_READ_BYTES: u64 = 4 * 1024 * 1024;
/// 尾部读取的最小窗口（64 KiB）。
const MIN_TAIL_READ_BYTES: u64 = 64 * 1024;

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

fn default_env_filter() -> EnvFilter {
    EnvFilter::try_from_env("ZENPIE_LOG").unwrap_or_else(|_| EnvFilter::new("info"))
}

fn build_rolling_appender(logs_dir: &Path, prefix: &str) -> io::Result<RollingFileAppender> {
    fs::create_dir_all(logs_dir)?;
    let _ = crate::dirs::restrict_dir(logs_dir);
    RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix(prefix)
        .filename_suffix("log")
        .max_log_files(DEFAULT_MAX_LOG_FILES)
        .build(logs_dir)
        .map_err(|e| io::Error::other(format!("初始化滚动日志文件失败：{e}")))
}

/// 初始化按日滚动的全局 `tracing` 持久化文件日志（自动桥接 `log::*` 事件）。
///
/// - `logs_dir`：日志目录（通常为 `&dirs.logs`）；
/// - `prefix`：文件名前缀（如 `"zenpied-runtime"` 或 `"zenpie-desktop"`），生成 `<prefix>.YYYY-MM-DD.log`；
/// - `also_stderr`：是否同时输出到 `stderr`（CLI / 开发模式为 `true`）。
///
/// 若 `logs_dir` 不可创建或不可写，静默降级为仅 `stderr`（当 `also_stderr == true`）或空操作，绝不 panic。
#[must_use]
pub fn init_file_logging(logs_dir: &Path, prefix: &str, also_stderr: bool) -> LogGuard {
    let filter = default_env_filter();
    match build_rolling_appender(logs_dir, prefix) {
        Ok(appender) => {
            let (non_blocking, guard) = tracing_appender::non_blocking(appender);
            let file_layer = tracing_subscriber::fmt::layer()
                .with_writer(non_blocking)
                .with_ansi(false)
                .with_target(true);
            let stderr_layer = also_stderr.then(|| {
                tracing_subscriber::fmt::layer()
                    .with_writer(std::io::stderr)
                    .with_target(true)
            });
            let init_ok = tracing_subscriber::registry()
                .with(filter)
                .with(file_layer)
                .with(stderr_layer)
                .try_init()
                .is_ok();
            LogGuard {
                _guard: init_ok.then_some(guard),
                file_enabled: init_ok,
            }
        }
        Err(_) => {
            if also_stderr {
                let _ = tracing_subscriber::registry()
                    .with(filter)
                    .with(
                        tracing_subscriber::fmt::layer()
                            .with_writer(std::io::stderr)
                            .with_target(true),
                    )
                    .try_init();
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

        // 用局部 subscriber 验证真实 RollingFileAppender + WorkerGuard 落盘与无 ANSI 输出
        let appender = build_rolling_appender(&logs_dir, "zenpied-runtime").expect("appender");
        let (non_blocking, guard) = tracing_appender::non_blocking(appender);
        let subscriber = tracing_subscriber::registry()
            .with(EnvFilter::new("info"))
            .with(
                tracing_subscriber::fmt::layer()
                    .with_writer(non_blocking)
                    .with_ansi(false)
                    .with_target(true),
            );
        tracing::subscriber::with_default(subscriber, || {
            tracing::info!(target: "zenpie::test", "line-one");
            tracing::warn!(target: "zenpie::test", "line-two");
            tracing::error!(target: "zenpie::test", "line-three");
        });
        // Drop guard 触发刷盘
        drop(guard);

        let files = list_log_files(&logs_dir);
        assert_eq!(files.len(), 1, "应生成一个每日滚动日志文件");
        assert!(files[0].name.starts_with("zenpied-runtime."));
        assert!(files[0].name.ends_with(".log"));
        assert!(files[0].size_bytes > 0);

        // 读取最后 2 行（同时支持传相对文件名和绝对路径）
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
    fn read_log_tail_enforces_path_confinement() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let logs_dir = tmp.path().join("logs");
        fs::create_dir_all(&logs_dir).expect("mkdir logs");
        let secret = tmp.path().join("secret.log");
        fs::write(&secret, "top-secret\n").expect("write secret");
        let inside = logs_dir.join("app.log");
        fs::write(&inside, "a\nb\nc\n").expect("write inside");

        // 1. 相对路径 `..` 穿越必须拒绝
        let err_parent =
            read_log_tail(&logs_dir, Path::new("../secret.log"), 10).expect_err("reject ..");
        assert_eq!(err_parent.kind(), io::ErrorKind::PermissionDenied);

        // 2. 指向 logs_dir 外部的绝对路径必须拒绝
        let err_outside = read_log_tail(&logs_dir, &secret, 10).expect_err("reject outside abs");
        assert_eq!(err_outside.kind(), io::ErrorKind::PermissionDenied);

        // 3. logs_dir 本身（目录而非文件）必须拒绝
        let err_dir = read_log_tail(&logs_dir, &logs_dir, 10).expect_err("reject dir");
        assert_eq!(err_dir.kind(), io::ErrorKind::PermissionDenied);

        // 4. 合法文件正常读取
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
        // 用普通文件占住 logs_dir 路径，使 create_dir_all 必然失败（跨三平台稳定复现不可写目录）
        let blocker = tmp.path().join("not-a-dir");
        fs::write(&blocker, b"occupied").expect("write blocker");

        let guard = init_file_logging(&blocker, "zenpied-runtime", false);
        assert!(!guard.is_file_enabled());
    }
}
