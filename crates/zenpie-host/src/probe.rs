//! Stage 7：单插件初始化崩溃探针隔离与 3 次 / 60 秒全局安全模式（03-plugin-abi.md 的「加载器的七个阶段」一节）。
//!
//! 全部状态落在 `<state-dir>` 下的小文件里，原子写入（`zenpie_x::atomic_write`）：
//!
//! | 文件 | 含义 |
//! | --- | --- |
//! | `loading-probe-<id>.json` | 正在初始化的原生动态库插件（按插件分文件避免并发覆盖）；初始化成功即删除 |
//! | `quarantine.json` | 被隔离的 `(plugin_id, sha256)`；同一插件换了新包（哈希变化）自动解除 |
//! | `running.json` | 本次运行的启动时间；正常退出时删除。启动时仍在 → 上次非正常退出 |
//! | `crash-history.json` | 最近的非正常退出时间戳 |
//! | `safe-mode.json` | 全局安全模式；只能显式清除（`zenpie safe-mode clear`） |
//!
//! 探针只能发现「进程死掉」这一类故障：纯 Rust `wasmi` Wasm 陷阱、`catch_unwind` 捕获的 panic 都不会让进程退出，
//! 它们在 Stage 4/5 就地转成错误，不写加载探针也不会触发隔离。

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// 触发安全模式的窗口。
pub const CRASH_WINDOW: Duration = Duration::from_secs(60);

/// 窗口内的非正常退出次数阈值。
pub const CRASH_THRESHOLD: usize = 3;

const LEGACY_PROBE: &str = "loading-probe.json";
const PROBE_PREFIX: &str = "loading-probe-";
const PROBE_SUFFIX: &str = ".json";
const QUARANTINE: &str = "quarantine.json";
const RUNNING: &str = "running.json";
const HISTORY: &str = "crash-history.json";
const SAFE_MODE: &str = "safe-mode.json";

fn probe_filename(plugin_id: &str) -> String {
    let sanitized: String = plugin_id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    format!("{PROBE_PREFIX}{sanitized}{PROBE_SUFFIX}")
}

fn ms(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// 正在初始化的插件（`loading-probe.json` 的内容）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeRecord {
    /// 插件 id。
    pub plugin_id: String,
    /// 版本。
    pub version: String,
    /// 联合 SHA-256。
    pub sha256: String,
    /// 写入时间（毫秒时间戳）。
    pub timestamp_ms: u64,
}

/// 一条隔离记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuarantineEntry {
    /// 插件 id。
    pub plugin_id: String,
    /// 被隔离的包摘要。
    pub sha256: String,
    /// 版本。
    pub version: String,
    /// 隔离时间（毫秒时间戳）。
    pub since_ms: u64,
}

/// 安全模式状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafeModeState {
    /// 进入时间（毫秒时间戳）。
    pub since_ms: u64,
    /// 原因。
    pub reason: String,
    /// 触发时窗口内的非正常退出时间戳。
    pub crashes_ms: Vec<u64>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct History {
    abnormal_exits_ms: Vec<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Running {
    started_ms: u64,
    pid: u32,
}

/// 一次启动的自检结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartupReport {
    /// 上次是否非正常退出。
    pub abnormal_exit: bool,
    /// 因上次初始化崩溃而新隔离的插件。
    pub newly_quarantined: Option<QuarantineEntry>,
    /// 当前是否处于安全模式（本次触发或此前未清除）。
    pub safe_mode: Option<SafeModeState>,
}

/// 崩溃探针与安全模式守卫。
#[derive(Debug)]
pub struct CrashGuard {
    dir: PathBuf,
    quarantine: Mutex<Vec<QuarantineEntry>>,
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> io::Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes).ok()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    zenpie_x::atomic_write(path, &bytes)
}

impl CrashGuard {
    /// 打开（或创建）状态目录。
    pub fn open(state_dir: impl Into<PathBuf>) -> io::Result<Self> {
        let dir = state_dir.into();
        std::fs::create_dir_all(&dir)?;
        let quarantine = read_json(&dir.join(QUARANTINE))?.unwrap_or_default();
        Ok(Self {
            dir,
            quarantine: Mutex::new(quarantine),
        })
    }

    /// 状态目录。
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// 进程启动时调用一次：结算上次的崩溃探针与非正常退出，必要时进入安全模式，并写入本次运行标记。
    pub fn startup(&self, now: SystemTime) -> io::Result<StartupReport> {
        let mut report = StartupReport::default();

        // 清理旧版单文件 `loading-probe.json`（不将其计入隔离，避免升级前并发/Wasm 编译残留导致误隔离）。
        zenpie_x::remove_if_exists(&self.dir.join(LEGACY_PROBE))?;

        let mut probe_paths: Vec<PathBuf> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if let Some(name) = path.file_name().and_then(|n| n.to_str())
                    && name.starts_with(PROBE_PREFIX)
                    && name.ends_with(PROBE_SUFFIX)
                {
                    probe_paths.push(path);
                }
            }
        }
        probe_paths.sort();
        for path in probe_paths {
            if let Some(probe) = read_json::<ProbeRecord>(&path)? {
                let entry = QuarantineEntry {
                    plugin_id: probe.plugin_id,
                    sha256: probe.sha256,
                    version: probe.version,
                    since_ms: ms(now),
                };
                self.add_quarantine(entry.clone())?;
                if report.newly_quarantined.is_none() {
                    report.newly_quarantined = Some(entry);
                }
            }
            zenpie_x::remove_if_exists(&path)?;
        }

        if let Some(prev) = read_json::<Running>(&self.dir.join(RUNNING))? {
            report.abnormal_exit = true;
            let mut history: History = read_json(&self.dir.join(HISTORY))?.unwrap_or_default();
            history.abnormal_exits_ms.push(prev.started_ms);
            let floor = ms(now).saturating_sub(CRASH_WINDOW.as_millis() as u64);
            history.abnormal_exits_ms.retain(|t| *t >= floor);
            write_json(&self.dir.join(HISTORY), &history)?;
            if history.abnormal_exits_ms.len() >= CRASH_THRESHOLD && self.safe_mode()?.is_none() {
                let state = SafeModeState {
                    since_ms: ms(now),
                    reason: format!(
                        "{} 秒内连续 {} 次非正常退出",
                        CRASH_WINDOW.as_secs(),
                        history.abnormal_exits_ms.len()
                    ),
                    crashes_ms: history.abnormal_exits_ms.clone(),
                };
                write_json(&self.dir.join(SAFE_MODE), &state)?;
            }
        }
        report.safe_mode = self.safe_mode()?;

        write_json(
            &self.dir.join(RUNNING),
            &Running {
                started_ms: ms(now),
                pid: std::process::id(),
            },
        )?;
        Ok(report)
    }

    /// 正常退出时调用：清除运行标记。
    pub fn clean_shutdown(&self) -> io::Result<()> {
        zenpie_x::remove_if_exists(&self.dir.join(RUNNING))
    }

    /// 开始初始化一个插件：写入并 `fsync` 探针。返回的守卫完成或析构时删除探针；
    /// 进程若在此期间死掉，探针留在磁盘上，下次启动即隔离该插件。
    pub fn begin_loading(
        &self,
        plugin_id: &str,
        version: &str,
        sha256: &str,
    ) -> io::Result<LoadingProbe> {
        let record = ProbeRecord {
            plugin_id: plugin_id.to_string(),
            version: version.to_string(),
            sha256: sha256.to_string(),
            timestamp_ms: ms(SystemTime::now()),
        };
        let path = self.dir.join(probe_filename(plugin_id));
        write_json(&path, &record)?;
        Ok(LoadingProbe { path: Some(path) })
    }

    /// `(plugin_id, sha256)` 是否被隔离。
    pub fn is_quarantined(&self, plugin_id: &str, sha256: &str) -> bool {
        self.quarantine
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|q| q.plugin_id == plugin_id && q.sha256 == sha256)
    }

    /// 全部隔离记录。
    pub fn quarantined(&self) -> Vec<QuarantineEntry> {
        self.quarantine
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// 解除某个插件的隔离，返回是否存在记录。
    pub fn release(&self, plugin_id: &str) -> io::Result<bool> {
        let mut q = self
            .quarantine
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let before = q.len();
        q.retain(|e| e.plugin_id != plugin_id);
        write_json(&self.dir.join(QUARANTINE), &*q)?;
        Ok(q.len() != before)
    }

    fn add_quarantine(&self, entry: QuarantineEntry) -> io::Result<()> {
        let mut q = self
            .quarantine
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        q.retain(|e| !(e.plugin_id == entry.plugin_id && e.sha256 == entry.sha256));
        q.push(entry);
        write_json(&self.dir.join(QUARANTINE), &*q)
    }

    /// 当前安全模式状态。
    pub fn safe_mode(&self) -> io::Result<Option<SafeModeState>> {
        read_json(&self.dir.join(SAFE_MODE))
    }

    /// 退出安全模式并清空崩溃历史。返回此前是否处于安全模式。
    pub fn clear_safe_mode(&self) -> io::Result<bool> {
        let was = self.safe_mode()?.is_some();
        zenpie_x::remove_if_exists(&self.dir.join(SAFE_MODE))?;
        zenpie_x::remove_if_exists(&self.dir.join(HISTORY))?;
        Ok(was)
    }
}

/// 初始化探针守卫。
#[derive(Debug)]
pub struct LoadingProbe {
    path: Option<PathBuf>,
}

impl LoadingProbe {
    /// 初始化完成（成功或以普通错误结束都算「没有崩溃」）。
    pub fn complete(mut self) -> io::Result<()> {
        match self.path.take() {
            Some(p) => zenpie_x::remove_if_exists(&p),
            None => Ok(()),
        }
    }
}

impl Drop for LoadingProbe {
    fn drop(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = zenpie_x::remove_if_exists(&p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(secs: u64) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(1_765_000_000 + secs)
    }

    #[test]
    fn crash_during_init_quarantines_exactly_that_package() {
        let dir = tempfile::tempdir().expect("tempdir");
        let guard = CrashGuard::open(dir.path()).expect("open");
        guard.startup(at(0)).expect("startup");
        let probe = guard
            .begin_loading("bad", "0.1.0", "sha-bad")
            .expect("probe");
        std::mem::forget(probe); // 模拟进程死在初始化中

        let guard = CrashGuard::open(dir.path()).expect("reopen");
        let report = guard.startup(at(10)).expect("startup");
        assert!(report.abnormal_exit);
        assert_eq!(
            report
                .newly_quarantined
                .as_ref()
                .map(|q| q.plugin_id.as_str()),
            Some("bad")
        );
        assert!(guard.is_quarantined("bad", "sha-bad"));
        assert!(
            !guard.is_quarantined("bad", "sha-new"),
            "新包（哈希变化）不受旧隔离影响"
        );
        assert!(report.safe_mode.is_none(), "一次崩溃不进安全模式");

        assert!(guard.release("bad").expect("release"));
        assert!(
            !CrashGuard::open(dir.path())
                .expect("reopen")
                .is_quarantined("bad", "sha-bad")
        );
    }

    #[test]
    fn completed_or_failed_init_leaves_no_probe() {
        let dir = tempfile::tempdir().expect("tempdir");
        let guard = CrashGuard::open(dir.path()).expect("open");
        guard
            .begin_loading("ok", "1", "s")
            .expect("probe")
            .complete()
            .expect("complete");
        drop(guard.begin_loading("err", "1", "s").expect("probe"));
        assert!(!dir.path().join(probe_filename("ok")).exists());
        assert!(!dir.path().join(probe_filename("err")).exists());
        assert!(!dir.path().join(LEGACY_PROBE).exists());
    }

    #[test]
    fn three_abnormal_exits_within_60s_enter_safe_mode_until_cleared() {
        let dir = tempfile::tempdir().expect("tempdir");
        let open = || CrashGuard::open(dir.path()).expect("open");
        assert!(open().startup(at(0)).expect("s").safe_mode.is_none());
        assert!(open().startup(at(10)).expect("s").safe_mode.is_none()); // 第 1 次非正常退出
        assert!(open().startup(at(20)).expect("s").safe_mode.is_none()); // 第 2 次
        let report = open().startup(at(30)).expect("s"); // 第 3 次
        let state = report.safe_mode.expect("进入安全模式");
        assert_eq!(state.crashes_ms.len(), 3);

        // 正常退出后再启动：安全模式保持，直到显式清除
        let g = open();
        g.clean_shutdown().expect("shutdown");
        assert!(open().startup(at(500)).expect("s").safe_mode.is_some());
        assert!(open().clear_safe_mode().expect("clear"));
        assert!(open().safe_mode().expect("read").is_none());
    }

    #[test]
    fn crashes_spread_beyond_the_window_do_not_trigger_safe_mode() {
        let dir = tempfile::tempdir().expect("tempdir");
        let open = || CrashGuard::open(dir.path()).expect("open");
        for t in [0, 40, 80, 120, 160] {
            assert!(
                open().startup(at(t)).expect("s").safe_mode.is_none(),
                "t={t}"
            );
        }
    }

    #[test]
    fn per_plugin_probes_do_not_clobber_and_legacy_probe_is_cleaned_without_quarantine() {
        let dir = tempfile::tempdir().expect("tempdir");
        // Write a stale legacy single-file probe left over from older versions.
        let legacy_path = dir.path().join(LEGACY_PROBE);
        write_json(
            &legacy_path,
            &ProbeRecord {
                plugin_id: "legacy-wasm".into(),
                version: "0.0.6".into(),
                sha256: "sha-legacy".into(),
                timestamp_ms: 1,
            },
        )
        .expect("write legacy");

        let guard = CrashGuard::open(dir.path()).expect("open");
        let report = guard.startup(at(0)).expect("startup");
        assert!(
            !legacy_path.exists(),
            "legacy loading-probe.json must be cleaned up on startup"
        );
        assert!(
            !guard.is_quarantined("legacy-wasm", "sha-legacy"),
            "legacy loading-probe.json must not falsely quarantine plugins on upgrade"
        );
        assert!(report.newly_quarantined.is_none());

        // Concurrent per-plugin probes write independent files without clobbering each other.
        let p1 = guard
            .begin_loading("dylib-a", "1.0.0", "sha-a")
            .expect("p1");
        let p2 = guard
            .begin_loading("dylib-b", "1.0.0", "sha-b")
            .expect("p2");
        assert!(dir.path().join(probe_filename("dylib-a")).is_file());
        assert!(dir.path().join(probe_filename("dylib-b")).is_file());
        p1.complete().expect("complete p1");
        assert!(!dir.path().join(probe_filename("dylib-a")).exists());
        assert!(dir.path().join(probe_filename("dylib-b")).is_file());
        std::mem::forget(p2);

        let guard2 = CrashGuard::open(dir.path()).expect("reopen");
        let report2 = guard2.startup(at(10)).expect("startup2");
        assert!(!guard2.is_quarantined("dylib-a", "sha-a"));
        assert!(guard2.is_quarantined("dylib-b", "sha-b"));
        assert_eq!(
            report2
                .newly_quarantined
                .as_ref()
                .map(|q| q.plugin_id.as_str()),
            Some("dylib-b")
        );
    }
}
