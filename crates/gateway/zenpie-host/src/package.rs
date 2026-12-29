use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use zenpie_x::archive::{
    ArchiveError, ExtractTarget, TarGzExtractOptions, extract_tar_gz_with,
    pack_tar_gz_deterministic,
};
pub use zenpie_x::crypto::sha256_hex;

use crate::{HostPolicy, Manifest};

pub const EXTENSION: &str = "zenpie-plugin";
pub const MAX_FILES: usize = 512;
pub const MAX_UNPACKED_BYTES: u64 = 64 << 20;
pub const MAX_ARCHIVE_BYTES: u64 = 64 << 20;

#[derive(Debug)]
#[non_exhaustive]
pub enum PackageError {
    Io(String),
    Manifest(String),
    UnsafeEntry(String),
    TooLarge(String),
    Missing(String),
}

impl std::fmt::Display for PackageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(v0) => write!(f, "IO 失败：{v0}"),
            Self::Manifest(v0) => write!(f, "plugin.toml 不合法：{v0}"),
            Self::UnsafeEntry(v0) => write!(
                f,
                "归档条目 `{v0}` 不安全（路径穿越、绝对路径、盘符或链接）"
            ),
            Self::TooLarge(v0) => write!(f, "归档超过限额：{v0}"),
            Self::Missing(v0) => write!(f, "归档缺少 {v0}"),
        }
    }
}

impl std::error::Error for PackageError {}

fn io(e: impl std::fmt::Display) -> PackageError {
    PackageError::Io(e.to_string())
}

fn collect(dir: &Path, manifest: &Manifest) -> Result<BTreeMap<String, PathBuf>, PackageError> {
    let mut files = BTreeMap::new();
    let check_regular = |rel: &str, p: &Path| -> Result<bool, PackageError> {
        let meta = match std::fs::symlink_metadata(p) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(io(e)),
        };
        if meta.file_type().is_symlink() {
            return Err(PackageError::UnsafeEntry(rel.to_string()));
        }
        Ok(meta.is_file())
    };
    for name in [
        "plugin.toml",
        "plugin.wasm",
        "icon.svg",
        "README.md",
        "LICENSE",
    ] {
        let p = dir.join(name);
        if check_regular(name, &p)? {
            files.insert(name.to_string(), p);
        }
    }
    if let Some(icon_rel) = manifest
        .ui
        .as_ref()
        .map(|u| u.icon.trim())
        .filter(|s| crate::is_safe_icon_rel_path(s))
    {
        let p = dir.join(icon_rel);
        if check_regular(icon_rel, &p)? {
            files.insert(icon_rel.to_string(), p);
        }
    }
    for sub in ["assets", "lib"] {
        let root = dir.join(sub);
        match std::fs::symlink_metadata(&root) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(PackageError::UnsafeEntry(sub.to_string()));
            }
            Ok(meta) if meta.is_dir() => walk(&root, sub, &mut files)?,
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io(e)),
        }
    }
    Ok(files)
}

fn walk(dir: &Path, rel: &str, out: &mut BTreeMap<String, PathBuf>) -> Result<(), PackageError> {
    for entry in std::fs::read_dir(dir).map_err(io)? {
        let entry = entry.map_err(io)?;
        let ty = entry.file_type().map_err(io)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let r = format!("{rel}/{name}");
        if ty.is_symlink() {
            return Err(PackageError::UnsafeEntry(r));
        } else if ty.is_dir() {
            walk(&entry.path(), &r, out)?;
        } else if ty.is_file() {
            out.insert(r, entry.path());
        }
    }
    Ok(())
}

pub fn pack(dir: &Path) -> Result<(Vec<u8>, String), PackageError> {
    let manifest_text = std::fs::read_to_string(dir.join("plugin.toml"))
        .map_err(|_| PackageError::Missing("plugin.toml".into()))?;
    let manifest =
        Manifest::parse(&manifest_text).map_err(|e| PackageError::Manifest(e.to_string()))?;
    manifest
        .validate(&HostPolicy::default())
        .map_err(|e| PackageError::Manifest(e.to_string()))?;
    let files = collect(dir, &manifest)?;
    for entry in manifest.entry_files() {
        if !files.contains_key(entry) {
            return Err(PackageError::Missing(entry.to_string()));
        }
    }
    if files.len() > MAX_FILES {
        return Err(PackageError::TooLarge(format!("{} 个文件", files.len())));
    }
    let mut payloads: Vec<(&str, Vec<u8>, u32)> = Vec::with_capacity(files.len());
    for (rel, path) in &files {
        let data = std::fs::read(path).map_err(io)?;
        let mode = if rel.starts_with("lib/") {
            0o755
        } else {
            0o644
        };
        payloads.push((rel.as_str(), data, mode));
    }
    let bytes = pack_tar_gz_deterministic(
        payloads
            .iter()
            .map(|(rel, data, mode)| (*rel, data.as_slice(), *mode)),
    )
    .map_err(map_archive_error)?;
    let sha = sha256_hex(&bytes);
    Ok((bytes, sha))
}

fn map_archive_error(err: ArchiveError) -> PackageError {
    match err {
        ArchiveError::UnsafePath { path, .. }
        | ArchiveError::UnsafeEntryType { path, .. }
        | ArchiveError::Rejected { path, .. } => PackageError::UnsafeEntry(path),
        ArchiveError::TooManyFiles { limit } => {
            PackageError::TooLarge(format!("超过 {limit} 个文件"))
        }
        ArchiveError::SizeLimitExceeded { limit, .. } => {
            PackageError::TooLarge(format!("解压后超过 {} MiB", limit >> 20))
        }
        ArchiveError::Io(m) | ArchiveError::Corrupt(m) => PackageError::Io(m),
        other => PackageError::Io(other.to_string()),
    }
}

#[derive(Debug, Clone)]
pub struct Unpacked {
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub files: usize,
    pub bytes: u64,
}

pub fn unpack(archive: &[u8], dest: &Path, policy: &HostPolicy) -> Result<Unpacked, PackageError> {
    if archive.len() as u64 > MAX_ARCHIVE_BYTES {
        return Err(PackageError::TooLarge(format!(
            "归档 {} 字节",
            archive.len()
        )));
    }
    std::fs::create_dir_all(dest).map_err(io)?;
    let options = TarGzExtractOptions {
        max_files: Some(MAX_FILES),
        max_file_bytes: None,
        max_total_bytes: Some(MAX_UNPACKED_BYTES),
        sync_files: false,
    };
    let summary = extract_tar_gz_with(archive, &options, |rel| {
        if rel.starts_with("data") {
            return Err(ArchiveError::Rejected {
                path: rel.display().to_string(),
                reason: "插件归档禁止包含 data/".into(),
            });
        }
        Ok(ExtractTarget::Write(dest.join(rel)))
    })
    .map_err(map_archive_error)?;
    let files = summary.files.len();
    let total = summary.total_bytes;
    let text = std::fs::read_to_string(dest.join("plugin.toml"))
        .map_err(|_| PackageError::Missing("plugin.toml".into()))?;
    let manifest = Manifest::parse(&text).map_err(|e| PackageError::Manifest(e.to_string()))?;
    manifest
        .validate(policy)
        .map_err(|e| PackageError::Manifest(e.to_string()))?;
    for entry in manifest.entry_files() {
        if !dest.join(entry).is_file() {
            return Err(PackageError::Missing(entry.to_string()));
        }
    }
    Ok(Unpacked {
        dir: dest.to_path_buf(),
        manifest,
        files,
        bytes: total,
    })
}
