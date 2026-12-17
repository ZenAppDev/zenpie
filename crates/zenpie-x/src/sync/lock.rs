use std::fs::{self, File, OpenOptions, TryLockError};
use std::path::Path;

use super::SyncError;

#[derive(Debug)]
pub struct SyncLock {
    file: File,
}

impl SyncLock {
    pub fn try_acquire(path: &Path) -> Result<Self, SyncError> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| SyncError::Io(e.to_string()))?;
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(path)
            .map_err(|e| SyncError::Io(e.to_string()))?;
        match file.try_lock() {
            Ok(()) => Ok(Self { file }),
            Err(TryLockError::WouldBlock) => Err(SyncError::Busy),
            Err(TryLockError::Error(e)) => Err(SyncError::Io(e.to_string())),
        }
    }
}

impl Drop for SyncLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusive_lock_rejects_second_holder_until_dropped() {
        let dir = tempfile::tempdir().expect("tempdir");
        let lock_path = dir.path().join("sync.lock");
        let first = SyncLock::try_acquire(&lock_path).expect("first lock");
        assert!(matches!(
            SyncLock::try_acquire(&lock_path),
            Err(SyncError::Busy)
        ));
        drop(first);
        let second = SyncLock::try_acquire(&lock_path).expect("second lock after drop");
        drop(second);
    }
}
