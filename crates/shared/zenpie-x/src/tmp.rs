use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};

use crate::unique_stamp;

#[derive(Debug)]
pub struct TempFile {
    path: PathBuf,
    file: Option<File>,
    persisted: bool,
}

impl TempFile {
    pub fn create_in(dir: &Path, prefix: &str) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        for _ in 0..16 {
            let path = dir.join(format!("{prefix}{}", unique_stamp()));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => {
                    return Ok(Self {
                        path,
                        file: Some(file),
                        persisted: false,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "failed to allocate unique temp file",
        ))
    }

    pub fn as_file(&self) -> &File {
        self.file.as_ref().expect("temp file open")
    }

    pub fn persist(mut self, target: &Path) -> io::Result<()> {
        drop(self.file.take());
        let mut attempt = 0u32;
        loop {
            match fs::rename(&self.path, target) {
                Ok(()) => {
                    self.persisted = true;
                    return Ok(());
                }
                Err(e)
                    if cfg!(windows)
                        && attempt < 5
                        && (e.kind() == io::ErrorKind::PermissionDenied
                            || matches!(e.raw_os_error(), Some(5 | 32 | 33))) =>
                {
                    #[cfg(windows)]
                    if let Ok(meta) = fs::metadata(target) {
                        let mut perms = meta.permissions();
                        if perms.readonly() {
                            #[expect(
                                clippy::permissions_set_readonly_false,
                                reason = "Windows-only FILE_ATTRIBUTE_READONLY clear before atomic rename"
                            )]
                            perms.set_readonly(false);
                            let _ = fs::set_permissions(target, perms);
                        }
                    }
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(10 << attempt));
                }
                Err(e) => return Err(e),
            }
        }
    }
}

impl Write for TempFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file
            .as_mut()
            .ok_or_else(|| io::Error::other("temp file closed"))?
            .write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file
            .as_mut()
            .ok_or_else(|| io::Error::other("temp file closed"))?
            .flush()
    }
}

impl Deref for TempFile {
    type Target = File;

    fn deref(&self) -> &Self::Target {
        self.as_file()
    }
}

impl DerefMut for TempFile {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.file.as_mut().expect("temp file open")
    }
}

impl Drop for TempFile {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.persisted {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[derive(Debug)]
pub struct TempDir {
    path: PathBuf,
    kept: bool,
}

impl TempDir {
    pub fn create_in(dir: &Path, prefix: &str) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        for _ in 0..16 {
            let path = dir.join(format!("{prefix}{}", unique_stamp()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path, kept: false }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "failed to allocate unique temp dir",
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn keep(mut self) -> PathBuf {
        self.kept = true;
        self.path.clone()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if !self.kept {
            let _ = crate::remove_dir_all_resilient(&self.path);
        }
    }
}
