//! 三平台系统原语：原子写、标准目录、IPC、钥匙串与进程回收。
//!
//! 已落地：
//!
//! - [`atomic_write`]：原子写（§2.2「原子写与动态加载」）；
//! - [`autostart`]：三平台用户级开机自启（LaunchAgent / systemd --user / HKCU Run）；
//! - [`dirs`]：三平台标准目录与 `ZENPIE_HOME` 隔离；
//! - [`ipc`]：本机 IPC 与单实例（Unix 域套接字 / Windows 命名管道）。

#![forbid(unsafe_code)]

pub mod autostart;
pub mod dirs;
pub mod ipc;
pub mod ota;

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

/// 原子写入文件：同目录临时文件 → 写入 → `fsync` → `rename` 覆盖 → 目录 `fsync`（Unix）。
///
/// 读者要么看到旧内容，要么看到完整的新内容，不会看到写了一半的文件；
/// 进程在任何一步被杀，原文件都保持不变。
///
/// - macOS：`rename` 换上的是新 inode，不会原地覆写已映射文件（§2.2）。
/// - Windows：`tempfile` 的 `persist` 用 `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`，
///   目标被其他进程短暂占用时会失败，这里按退避重试几次。
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;

    let mut tmp = tempfile::Builder::new()
        .prefix(".zenpie-tmp-")
        .tempfile_in(dir)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;

    let mut tmp = Some(tmp);
    let mut attempt = 0u32;
    loop {
        let file = tmp
            .take()
            .ok_or_else(|| io::Error::other("临时文件已被消费"))?;
        match file.persist(path) {
            Ok(_) => break,
            Err(e) if cfg!(windows) && attempt < 5 => {
                attempt += 1;
                tmp = Some(e.file);
                std::thread::sleep(std::time::Duration::from_millis(10 << attempt));
            }
            Err(e) => return Err(e.error),
        }
    }
    sync_dir(dir)
}

/// 目录 `fsync`：让 `rename` 本身持久化。Windows 不支持打开目录做 `fsync`，直接跳过。
fn sync_dir(dir: &Path) -> io::Result<()> {
    if cfg!(unix) {
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// 删除文件；文件不存在视为成功。
pub fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_overwrites_atomically() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("nested/state.json");
        atomic_write(&path, b"one").expect("first write");
        assert_eq!(fs::read(&path).expect("read"), b"one");
        atomic_write(&path, b"two-longer").expect("overwrite");
        assert_eq!(fs::read(&path).expect("read"), b"two-longer");

        // 不留临时文件
        let leftovers: Vec<_> = fs::read_dir(path.parent().expect("parent"))
            .expect("read_dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with(".zenpie-tmp-"))
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn remove_missing_is_ok() {
        let dir = tempfile::tempdir().expect("tempdir");
        remove_if_exists(&dir.path().join("nope")).expect("missing ok");
    }
}
