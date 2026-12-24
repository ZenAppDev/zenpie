use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{OtaError, io_path};

pub const UPDATE_LOCK_FILE: &str = "update.lock";

pub(crate) fn open_lock_file(path: &Path) -> io::Result<File> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
}

#[derive(Debug)]
pub struct OtaLock {
    _file: File,
    path: PathBuf,
}

impl OtaLock {
    pub fn try_acquire(update_dir: &Path) -> Option<Self> {
        let path = update_dir.join(UPDATE_LOCK_FILE);
        let file = open_lock_file(&path).ok()?;
        file.try_lock().ok()?;
        Some(Self { _file: file, path })
    }

    pub fn acquire_blocking(update_dir: &Path, timeout: Duration) -> Result<Self, OtaError> {
        let path = update_dir.join(UPDATE_LOCK_FILE);
        let started = Instant::now();
        loop {
            let file = open_lock_file(&path).map_err(|e| io_path(&path, e))?;
            if file.try_lock().is_ok() {
                return Ok(Self { _file: file, path });
            }
            if started.elapsed() >= timeout {
                return Err(OtaError::Replace(format!(
                    "获取更新锁 {UPDATE_LOCK_FILE} 超时"
                )));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn is_locked(update_dir: &Path) -> bool {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(update_dir.join(UPDATE_LOCK_FILE))
            .is_ok_and(|f| f.try_lock().is_err())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn keep_until_exit(self) {
        std::mem::forget(self);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExternalPackageManager {
    Homebrew,
    Scoop,
}

impl ExternalPackageManager {
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Homebrew => "Homebrew",
            Self::Scoop => "Scoop",
        }
    }

    pub const fn upgrade_command(self) -> &'static str {
        match self {
            Self::Homebrew => "brew upgrade zenpie",
            Self::Scoop => "scoop update zenpie",
        }
    }
}

fn classify_managed_path(path: &Path) -> Option<ExternalPackageManager> {
    let norm = crate::strip_verbatim_prefix(path)
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    if [
        "/opt/homebrew/cellar/",
        "/usr/local/cellar/",
        "/linuxbrew/cellar/",
        "/cellar/zenpie/",
    ]
    .iter()
    .any(|p| norm.contains(p))
    {
        return Some(ExternalPackageManager::Homebrew);
    }
    (["/scoop/apps/", "/scoop/shims/"]
        .iter()
        .any(|p| norm.contains(p)))
    .then_some(ExternalPackageManager::Scoop)
}

pub fn detect_external_package_manager(exe: &Path) -> Option<ExternalPackageManager> {
    classify_managed_path(exe).or_else(|| classify_managed_path(&fs::canonicalize(exe).ok()?))
}
