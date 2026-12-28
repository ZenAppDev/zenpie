use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

const CRASH_WINDOW: Duration = Duration::from_secs(60);
const CRASH_THRESHOLD: usize = 3;

const LEGACY_PROBE: &str = "loading-probe.json";
const PROBE_PREFIX: &str = "loading-probe-";
const PROBE_SUFFIX: &str = ".json";
const QUARANTINE: &str = "quarantine.json";
const RUNNING: &str = "running.json";
const HISTORY: &str = "crash-history.json";
const SAFE_MODE: &str = "safe-mode.json";

fn ms(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct ProbeRecord {
    plugin_id: String,
    version: String,
    sha256: String,
    timestamp_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuarantineEntry {
    pub plugin_id: String,
    pub sha256: String,
    pub version: String,
    pub since_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafeModeState {
    pub since_ms: u64,
    pub reason: String,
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

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StartupReport {
    pub abnormal_exit: bool,
    pub newly_quarantined: Option<QuarantineEntry>,
    pub safe_mode: Option<SafeModeState>,
}

#[derive(Debug)]
pub struct CrashGuard {
    dir: PathBuf,
    quarantine: Mutex<Vec<QuarantineEntry>>,
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &Path) -> io::Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(zenpie_x::json::from_slice(&bytes).ok()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let bytes = zenpie_x::json::to_vec_pretty(value).map_err(io::Error::other)?;
    zenpie_x::atomic_write(path, &bytes)
}

fn write_json_nosync<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let bytes = zenpie_x::json::to_vec_pretty(value).map_err(io::Error::other)?;
    zenpie_x::atomic_write_nosync(path, &bytes)
}

impl CrashGuard {
    pub fn open(state_dir: impl Into<PathBuf>) -> io::Result<Self> {
        let dir = state_dir.into();
        std::fs::create_dir_all(&dir)?;
        let quarantine = read_json(&dir.join(QUARANTINE))?.unwrap_or_default();
        Ok(Self {
            dir,
            quarantine: Mutex::new(quarantine),
        })
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn startup(&self, now: SystemTime) -> io::Result<StartupReport> {
        let mut report = StartupReport::default();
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

        write_json_nosync(
            &self.dir.join(RUNNING),
            &Running {
                started_ms: ms(now),
                pid: std::process::id(),
            },
        )?;
        Ok(report)
    }

    pub fn clean_shutdown(&self) -> io::Result<()> {
        zenpie_x::remove_if_exists(&self.dir.join(RUNNING))
    }

    pub fn is_quarantined(&self, plugin_id: &str, sha256: &str) -> bool {
        self.quarantine
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|q| q.plugin_id == plugin_id && q.sha256 == sha256)
    }

    pub fn quarantined(&self) -> Vec<QuarantineEntry> {
        self.quarantine
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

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

    pub fn safe_mode(&self) -> io::Result<Option<SafeModeState>> {
        read_json(&self.dir.join(SAFE_MODE))
    }

    pub fn clear_safe_mode(&self) -> io::Result<bool> {
        let was = self.safe_mode()?.is_some();
        zenpie_x::remove_if_exists(&self.dir.join(SAFE_MODE))?;
        zenpie_x::remove_if_exists(&self.dir.join(HISTORY))?;
        Ok(was)
    }
}
