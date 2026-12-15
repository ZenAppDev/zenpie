//! OTA 启动崩溃对账与残留暂存/旧二进制清扫（docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};

use super::archive::sha256_file;
use super::replace::{is_pid_alive, lock_path_for, remove_file_brief_retry};
use super::{MAX_PENDING_ATTEMPTS, OtaError, PendingManifest, PendingUpdate, SemVer};

/// 启动崩溃对账（docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
///
/// - 若 `manifest.version == current_version`：清理暂存并返回 `Applied(ver)`；
/// - 若 `manifest.version > current_version`、全部 `.pending` SHA-256 有效且 `attempts < 3`：
///   先原子持久化 `attempts + 1`（失败则放弃装弹防止死循环），再调用 `arm_fn` 装弹并返回 `Armed(ver)`；
/// - 其他情况（无暂存、不完整、过时、哈希损坏、已达 3 次上限）：清扫暂存并返回 `None`。
pub fn reconcile_pending_update<F>(
    data_dir: &Path,
    current_version: &str,
    arm_fn: F,
) -> PendingUpdate
where
    F: FnOnce(&Path, &PendingManifest) -> Result<(), OtaError>,
{
    let update_dir = data_dir.join("update");
    if !update_dir.is_dir() {
        return PendingUpdate::None;
    }
    let manifest_path = update_dir.join("manifest.json");
    let Ok(raw) = fs::read(&manifest_path) else {
        clean_update_dir(&update_dir);
        return PendingUpdate::None;
    };
    let Ok(manifest) = serde_json::from_slice::<PendingManifest>(&raw) else {
        clean_update_dir(&update_dir);
        return PendingUpdate::None;
    };
    let (Some(cur), Some(target)) = (
        SemVer::parse(current_version),
        SemVer::parse(&manifest.version),
    ) else {
        clean_update_dir(&update_dir);
        return PendingUpdate::None;
    };
    if target == cur {
        clean_update_dir(&update_dir);
        return PendingUpdate::Applied(manifest.version);
    }
    if target < cur || manifest.entries.is_empty() {
        clean_update_dir(&update_dir);
        return PendingUpdate::None;
    }

    let attempts_path = update_dir.join("attempts");
    let attempts = fs::read_to_string(&attempts_path)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);
    if attempts >= MAX_PENDING_ATTEMPTS {
        clean_update_dir(&update_dir);
        return PendingUpdate::None;
    }

    for entry in &manifest.entries {
        let pending = update_dir.join(&entry.pending_file);
        match sha256_file(&pending) {
            Ok(actual) if actual == entry.sha256 => {}
            _ => {
                clean_update_dir(&update_dir);
                return PendingUpdate::None;
            }
        }
    }

    let next = attempts.saturating_add(1).to_string();
    if crate::atomic_write(&attempts_path, next.as_bytes()).is_err() {
        return PendingUpdate::None;
    }

    if arm_fn(&manifest_path, &manifest).is_ok() {
        PendingUpdate::Armed(manifest.version)
    } else {
        PendingUpdate::None
    }
}

fn clean_update_dir(update_dir: &Path) {
    let Ok(rd) = fs::read_dir(update_dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let _ = fs::remove_dir_all(&path);
        } else if entry
            .file_name()
            .to_str()
            .is_some_and(|s| s.starts_with("zenpie-update-helper-"))
        {
            remove_file_brief_retry(&path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
}

/// 清理系统临时目录中已退出进程的 `zenpie-update-<pid>-*` 残留（docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
pub fn cleanup_stale_stages(temp_dir: &Path) -> usize {
    let Ok(rd) = fs::read_dir(temp_dir) else {
        return 0;
    };
    let my_pid = std::process::id();
    let mut removed = 0;
    for entry in rd.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        let Some(rest) = s.strip_prefix("zenpie-update-") else {
            continue;
        };
        let Some(pid_str) = rest.split('-').next() else {
            continue;
        };
        let Ok(pid) = pid_str.parse::<u32>() else {
            continue;
        };
        if pid == my_pid || is_pid_alive(pid) {
            continue;
        }
        let path = entry.path();
        let ok = if path.is_dir() {
            fs::remove_dir_all(&path).is_ok()
        } else {
            fs::remove_file(&path).is_ok()
        };
        if ok {
            removed += 1;
        }
    }
    removed
}

/// 非阻塞清理上次更新残留的 `.zenpie-previous` 与旧 helper（docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
///
/// 若 `<exe>.zenpie-update-lock` 正被活跃替换器持有，立即跳过绝不阻塞或误删。
pub fn cleanup_previous_binaries(data_dir: &Path, targets: &[PathBuf]) {
    let Some(first) = targets.first() else {
        return;
    };
    if crate::suffixed(first, ".zenpie-update-lock.d").is_dir() {
        return;
    }
    let lock_path = lock_path_for(first);
    let _guard = if lock_path.exists() {
        let Ok(file) = OpenOptions::new().read(true).write(true).open(&lock_path) else {
            return;
        };
        if file.try_lock().is_err() {
            return;
        }
        Some(file)
    } else {
        None
    };

    for target in targets {
        let mut prev_os = target.as_os_str().to_os_string();
        prev_os.push(".zenpie-previous");
        remove_file_brief_retry(&PathBuf::from(prev_os));

        let mut inc_os = target.as_os_str().to_os_string();
        inc_os.push(".zenpie-incoming");
        remove_file_brief_retry(&PathBuf::from(inc_os));

        if let (Some(parent), Some(base_name)) =
            (target.parent(), target.file_name().and_then(|n| n.to_str()))
            && let Ok(rd) = fs::read_dir(parent)
        {
            let prefix = format!("{base_name}.zenpie-previous.");
            for entry in rd.flatten() {
                if entry
                    .file_name()
                    .to_str()
                    .is_some_and(|s| s.starts_with(&prefix))
                {
                    remove_file_brief_retry(&entry.path());
                }
            }
        }
    }
    let update_dir = data_dir.join("update");
    if let Ok(rd) = fs::read_dir(&update_dir) {
        for entry in rd.flatten() {
            let name = entry.file_name();
            let Some(s) = name.to_str() else { continue };
            if s.starts_with("zenpie-update-helper-") {
                remove_file_brief_retry(&entry.path());
            }
        }
    }
}
