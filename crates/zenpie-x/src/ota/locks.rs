use std::fs::{self, File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::OtaError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtaLockKind {
    Stage,
    Apply,
    Owner,
}

impl OtaLockKind {
    pub const fn file_name(self) -> &'static str {
        match self {
            Self::Stage => "stage.lock",
            Self::Apply => "apply.lock",
            Self::Owner => "owner.lock",
        }
    }
}

#[derive(Debug)]
pub struct OtaLock {
    _file: File,
    kind: OtaLockKind,
    path: PathBuf,
}

impl OtaLock {
    pub fn try_acquire(update_dir: &Path, kind: OtaLockKind) -> Option<Self> {
        fs::create_dir_all(update_dir).ok()?;
        let path = update_dir.join(kind.file_name());
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .ok()?;
        file.try_lock().ok()?;
        Some(Self {
            _file: file,
            kind,
            path,
        })
    }

    pub fn acquire_blocking(
        update_dir: &Path,
        kind: OtaLockKind,
        timeout: Duration,
    ) -> Result<Self, OtaError> {
        fs::create_dir_all(update_dir)
            .map_err(|e| OtaError::Io(format!("{}: {e}", update_dir.display())))?;
        let path = update_dir.join(kind.file_name());
        let started = Instant::now();
        loop {
            let file = OpenOptions::new()
                .create(true)
                .read(true)
                .write(true)
                .truncate(false)
                .open(&path)
                .map_err(|e| OtaError::Io(format!("{}: {e}", path.display())))?;
            if file.try_lock().is_ok() {
                return Ok(Self {
                    _file: file,
                    kind,
                    path,
                });
            }
            if started.elapsed() >= timeout {
                return Err(OtaError::Replace(format!(
                    "获取更新锁 {} 超时",
                    kind.file_name()
                )));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn is_locked(update_dir: &Path, kind: OtaLockKind) -> bool {
        let path = update_dir.join(kind.file_name());
        let Ok(file) = OpenOptions::new().read(true).write(true).open(&path) else {
            return false;
        };
        file.try_lock().is_err()
    }

    pub fn kind(&self) -> OtaLockKind {
        self.kind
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

fn normalized_slash_lower(path: &Path) -> String {
    crate::strip_verbatim_prefix(path)
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase()
}

fn classify_managed_path(path: &Path) -> Option<ExternalPackageManager> {
    let norm = normalized_slash_lower(path);
    if norm.contains("/opt/homebrew/cellar/")
        || norm.contains("/usr/local/cellar/")
        || norm.contains("/linuxbrew/cellar/")
        || norm.contains("/cellar/zenpie/")
    {
        return Some(ExternalPackageManager::Homebrew);
    }
    if norm.contains("/scoop/apps/") || norm.contains("/scoop/shims/") {
        return Some(ExternalPackageManager::Scoop);
    }
    None
}

pub fn detect_external_package_manager(exe: &Path) -> Option<ExternalPackageManager> {
    if let Some(mgr) = classify_managed_path(exe) {
        return Some(mgr);
    }
    let canonical = fs::canonicalize(exe).ok()?;
    classify_managed_path(&canonical)
}
