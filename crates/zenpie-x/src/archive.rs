use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use thiserror::Error;

use crate::crypto::Sha256Hasher;
pub use crate::crypto::hex_lower;

pub const STREAM_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ArchiveError {
    #[error("归档 IO 失败：{0}")]
    Io(String),
    #[error("归档损坏：{0}")]
    Corrupt(String),
    #[error("归档路径 `{path}` 不安全：{reason}")]
    UnsafePath { path: String, reason: String },
    #[error("归档条目 `{path}` 为禁止类型（{kind}）")]
    UnsafeEntryType { path: String, kind: &'static str },
    #[error("归档文件数超过上限（{limit}）")]
    TooManyFiles { limit: usize },
    #[error("归档条目 `{path}` 解压超过上限（{limit} 字节）")]
    SizeLimitExceeded { path: String, limit: u64 },
    #[error("{reason}")]
    Rejected { path: String, reason: String },
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TarGzExtractOptions {
    pub max_files: Option<usize>,
    pub max_file_bytes: Option<u64>,
    pub max_total_bytes: Option<u64>,
    pub sync_files: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExtractTarget {
    Skip,
    Write(PathBuf),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedFile {
    pub rel_path: PathBuf,
    pub dest_path: PathBuf,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtractSummary {
    pub files: Vec<ExtractedFile>,
    pub total_bytes: u64,
}

pub fn validate_relative_path(raw: &str) -> Result<PathBuf, ArchiveError> {
    if raw.is_empty() {
        return Err(ArchiveError::UnsafePath {
            path: raw.to_string(),
            reason: "归档包含空路径".into(),
        });
    }
    if raw.contains('\\') || raw.contains(':') || raw.contains('\0') {
        return Err(ArchiveError::UnsafePath {
            path: raw.to_string(),
            reason: "归档路径包含禁止字符".into(),
        });
    }
    if raw.starts_with('/') {
        return Err(ArchiveError::UnsafePath {
            path: raw.to_string(),
            reason: "归档包含绝对路径".into(),
        });
    }
    let mut normalized = PathBuf::new();
    for comp in Path::new(raw).components() {
        match comp {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(ArchiveError::UnsafePath {
                    path: raw.to_string(),
                    reason: "归档包含越界路径".into(),
                });
            }
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err(ArchiveError::UnsafePath {
            path: raw.to_string(),
            reason: "归档路径缺少文件名".into(),
        });
    }
    Ok(normalized)
}

pub fn validate_dir_path(raw: &str) -> Result<(), ArchiveError> {
    if raw.starts_with('/') {
        return Err(ArchiveError::UnsafePath {
            path: raw.to_string(),
            reason: "归档包含绝对路径".into(),
        });
    }
    if raw.contains('\\') || raw.contains(':') || raw.contains('\0') {
        return Err(ArchiveError::UnsafePath {
            path: raw.to_string(),
            reason: "归档路径包含禁止字符".into(),
        });
    }
    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() || trimmed == "." {
        return Ok(());
    }
    let _ = validate_relative_path(trimmed)?;
    Ok(())
}

pub fn copy_limited_with_sha256(
    mut reader: impl Read,
    dest: &Path,
    entry_label: &str,
    max_file_bytes: Option<u64>,
    remaining_total_bytes: Option<u64>,
    sync: bool,
) -> Result<(String, u64), ArchiveError> {
    copy_limited_with_sha256_dyn(
        &mut reader,
        dest,
        entry_label,
        max_file_bytes,
        remaining_total_bytes,
        sync,
    )
}

#[inline(never)]
fn copy_limited_with_sha256_dyn(
    reader: &mut dyn Read,
    dest: &Path,
    entry_label: &str,
    max_file_bytes: Option<u64>,
    remaining_total_bytes: Option<u64>,
    sync: bool,
) -> Result<(String, u64), ArchiveError> {
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| ArchiveError::Io(format!("{}: {e}", parent.display())))?;
    }
    let file =
        File::create(dest).map_err(|e| ArchiveError::Io(format!("{}: {e}", dest.display())))?;
    let mut writer = BufWriter::with_capacity(STREAM_CHUNK_BYTES, file);
    let mut hasher = Sha256Hasher::new();
    let mut buf = [0u8; STREAM_CHUNK_BYTES];
    let mut written: u64 = 0;

    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| ArchiveError::Corrupt(format!("解压读取失败：{e}")))?;
        if n == 0 {
            break;
        }
        written = written.saturating_add(n as u64);
        if let Some(limit) = max_file_bytes
            && written > limit
        {
            drop(writer);
            let _ = fs::remove_file(dest);
            return Err(ArchiveError::SizeLimitExceeded {
                path: entry_label.to_string(),
                limit,
            });
        }
        if let Some(remaining) = remaining_total_bytes
            && written > remaining
        {
            drop(writer);
            let _ = fs::remove_file(dest);
            return Err(ArchiveError::SizeLimitExceeded {
                path: entry_label.to_string(),
                limit: remaining,
            });
        }
        hasher.update(&buf[..n]);
        writer
            .write_all(&buf[..n])
            .map_err(|e| ArchiveError::Io(format!("{}: {e}", dest.display())))?;
    }

    writer
        .flush()
        .map_err(|e| ArchiveError::Io(format!("{}: {e}", dest.display())))?;
    if sync {
        writer
            .into_inner()
            .map_err(|e| ArchiveError::Io(format!("{}: {}", dest.display(), e.error())))?
            .sync_all()
            .map_err(|e| ArchiveError::Io(format!("{}: {e}", dest.display())))?;
    }
    Ok((hasher.finalize_hex(), written))
}

pub fn extract_tar_gz_with<R, F>(
    mut reader: R,
    options: &TarGzExtractOptions,
    mut select: F,
) -> Result<ExtractSummary, ArchiveError>
where
    R: Read,
    F: FnMut(&Path) -> Result<ExtractTarget, ArchiveError>,
{
    extract_tar_gz_with_dyn(&mut reader, options, &mut select)
}

#[inline(never)]
fn extract_tar_gz_with_dyn(
    reader: &mut dyn Read,
    options: &TarGzExtractOptions,
    select: &mut dyn FnMut(&Path) -> Result<ExtractTarget, ArchiveError>,
) -> Result<ExtractSummary, ArchiveError> {
    let mut archive = tar::Archive::new(GzDecoder::new(reader));
    let entries = archive
        .entries()
        .map_err(|e| ArchiveError::Corrupt(format!("无法读取 tar 归档：{e}")))?;

    let mut summary = ExtractSummary::default();

    for entry in entries {
        let entry = entry.map_err(|e| ArchiveError::Corrupt(format!("tar 条目损坏：{e}")))?;
        let kind = entry.header().entry_type();
        let raw_owned = {
            let raw_bytes = entry.path_bytes();
            let raw_display = String::from_utf8_lossy(&raw_bytes).into_owned();

            if kind.is_symlink() {
                return Err(ArchiveError::UnsafeEntryType {
                    path: raw_display,
                    kind: "符号链接",
                });
            }
            if kind.is_hard_link() {
                return Err(ArchiveError::UnsafeEntryType {
                    path: raw_display,
                    kind: "硬链接",
                });
            }

            std::str::from_utf8(&raw_bytes)
                .map(ToString::to_string)
                .map_err(|_| ArchiveError::UnsafePath {
                    path: raw_display,
                    reason: "tar 条目路径不是合法 UTF-8".into(),
                })?
        };
        let raw = raw_owned.as_str();

        if kind.is_dir() {
            validate_dir_path(raw)?;
            continue;
        }
        if !kind.is_file() {
            return Err(ArchiveError::UnsafeEntryType {
                path: raw.to_string(),
                kind: "非普通文件条目",
            });
        }

        let rel_path = validate_relative_path(raw)?;
        let dest_path = match select(&rel_path)? {
            ExtractTarget::Skip => continue,
            ExtractTarget::Write(dest) => dest,
        };

        if let Some(max_files) = options.max_files
            && summary.files.len() >= max_files
        {
            return Err(ArchiveError::TooManyFiles { limit: max_files });
        }

        let remaining_total = options
            .max_total_bytes
            .map(|limit| limit.saturating_sub(summary.total_bytes));
        let (sha256, bytes) = copy_limited_with_sha256(
            entry,
            &dest_path,
            raw,
            options.max_file_bytes,
            remaining_total,
            options.sync_files,
        )
        .map_err(|err| match err {
            ArchiveError::SizeLimitExceeded { path, .. }
                if options.max_total_bytes.is_some()
                    && options
                        .max_file_bytes
                        .is_none_or(|fl| remaining_total.is_some_and(|rem| rem < fl)) =>
            {
                ArchiveError::SizeLimitExceeded {
                    path,
                    limit: options.max_total_bytes.unwrap_or(0),
                }
            }
            other => other,
        })?;

        summary.total_bytes = summary.total_bytes.saturating_add(bytes);
        summary.files.push(ExtractedFile {
            rel_path,
            dest_path,
            bytes,
            sha256,
        });
    }

    Ok(summary)
}

pub fn pack_tar_gz_deterministic<'a, I>(entries: I) -> Result<Vec<u8>, ArchiveError>
where
    I: IntoIterator<Item = (&'a str, &'a [u8], u32)>,
{
    let gz = GzEncoder::new(Vec::new(), Compression::best());
    let mut tar = tar::Builder::new(gz);
    tar.mode(tar::HeaderMode::Deterministic);
    for (rel, data, mode) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(mode);
        header.set_mtime(0);
        header.set_uid(0);
        header.set_gid(0);
        header.set_entry_type(tar::EntryType::Regular);
        header.set_cksum();
        tar.append_data(&mut header, rel, data)
            .map_err(|e| ArchiveError::Io(e.to_string()))?;
    }
    tar.into_inner()
        .map_err(|e| ArchiveError::Io(e.to_string()))?
        .finish()
        .map_err(|e| ArchiveError::Io(e.to_string()))
}

pub fn extract_tar_gz_to_dir<R: Read>(
    reader: R,
    dest_dir: &Path,
    options: &TarGzExtractOptions,
) -> Result<ExtractSummary, ArchiveError> {
    fs::create_dir_all(dest_dir)
        .map_err(|e| ArchiveError::Io(format!("{}: {e}", dest_dir.display())))?;
    extract_tar_gz_with(reader, options, |rel| {
        Ok(ExtractTarget::Write(dest_dir.join(rel)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    #[test]
    fn deterministic_pack_roundtrips_with_identical_bytes() {
        let a = pack_tar_gz_deterministic([
            ("a.txt", b"hello".as_slice(), 0o644),
            ("bin/run", b"ok".as_slice(), 0o755),
        ])
        .expect("pack 1");
        let b = pack_tar_gz_deterministic([
            ("a.txt", b"hello".as_slice(), 0o644),
            ("bin/run", b"ok".as_slice(), 0o755),
        ])
        .expect("pack 2");
        assert_eq!(a, b);
        let dst = tempfile::tempdir().expect("tempdir");
        let summary =
            extract_tar_gz_to_dir(a.as_slice(), dst.path(), &TarGzExtractOptions::default())
                .expect("extract");
        assert_eq!(summary.files.len(), 2);
        assert_eq!(fs::read(dst.path().join("a.txt")).expect("read"), b"hello");
    }

    fn raw_tar_gz(entries: &[(&str, &[u8], tar::EntryType)]) -> Vec<u8> {
        let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        for (path, data, ty) in entries {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(*ty);
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            let name = h.as_old_mut().name.as_mut();
            name[..path.len()].copy_from_slice(path.as_bytes());
            h.set_cksum();
            tar.append(&h, *data).expect("append entry");
        }
        tar.into_inner()
            .expect("finish tar")
            .finish()
            .expect("finish gzip")
    }

    #[test]
    fn extracts_valid_tar_gz_and_computes_sha256() {
        let bytes = raw_tar_gz(&[
            ("dir/", b"", tar::EntryType::Directory),
            ("./a.txt", b"hello", tar::EntryType::Regular),
            ("dir/b.bin", b"world!", tar::EntryType::Regular),
        ]);
        let tmp = tempfile::tempdir().expect("tempdir");
        let summary = extract_tar_gz_to_dir(
            bytes.as_slice(),
            tmp.path(),
            &TarGzExtractOptions {
                max_files: Some(10),
                max_file_bytes: Some(1024),
                max_total_bytes: Some(2048),
                sync_files: true,
            },
        )
        .expect("extract");

        assert_eq!(summary.files.len(), 2);
        assert_eq!(summary.total_bytes, 11);
        assert_eq!(
            fs::read(tmp.path().join("a.txt")).expect("read a"),
            b"hello"
        );
        assert_eq!(
            fs::read(tmp.path().join("dir/b.bin")).expect("read b"),
            b"world!"
        );
        assert_eq!(summary.files[0].sha256, crate::crypto::sha256_hex(b"hello"));
    }

    #[test]
    fn rejects_traversal_absolute_backslash_drive_and_links() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let opts = TarGzExtractOptions::default();

        for bad_path in ["../evil", "a/../../b", "/etc/passwd", "a\\b", "C:evil"] {
            let bytes = raw_tar_gz(&[(bad_path, b"x", tar::EntryType::Regular)]);
            let err =
                extract_tar_gz_to_dir(bytes.as_slice(), tmp.path(), &opts).expect_err(bad_path);
            assert!(
                matches!(err, ArchiveError::UnsafePath { .. }),
                "{bad_path}: {err}"
            );
        }

        for (name, ty) in [
            ("sym", tar::EntryType::Symlink),
            ("hard", tar::EntryType::Link),
            ("fifo", tar::EntryType::Fifo),
        ] {
            let bytes = raw_tar_gz(&[(name, b"", ty)]);
            let err = extract_tar_gz_to_dir(bytes.as_slice(), tmp.path(), &opts).expect_err(name);
            assert!(
                matches!(err, ArchiveError::UnsafeEntryType { .. }),
                "{name}: {err}"
            );
        }
    }

    #[test]
    fn enforces_per_file_total_bytes_and_file_count_limits() {
        let tmp = tempfile::tempdir().expect("tempdir");

        let big = vec![b'A'; 4096];
        let bytes = raw_tar_gz(&[("bomb.bin", &big, tar::EntryType::Regular)]);
        let err = extract_tar_gz_to_dir(
            bytes.as_slice(),
            tmp.path(),
            &TarGzExtractOptions {
                max_file_bytes: Some(1024),
                ..Default::default()
            },
        )
        .expect_err("per-file limit");
        assert!(matches!(
            err,
            ArchiveError::SizeLimitExceeded { limit: 1024, .. }
        ));
        assert!(!tmp.path().join("bomb.bin").exists());

        let bytes = raw_tar_gz(&[
            ("one.bin", &[b'1'; 600], tar::EntryType::Regular),
            ("two.bin", &[b'2'; 600], tar::EntryType::Regular),
        ]);
        let err = extract_tar_gz_to_dir(
            bytes.as_slice(),
            tmp.path(),
            &TarGzExtractOptions {
                max_total_bytes: Some(1000),
                ..Default::default()
            },
        )
        .expect_err("total limit");
        assert!(matches!(
            err,
            ArchiveError::SizeLimitExceeded { limit: 1000, .. }
        ));
        assert!(!tmp.path().join("two.bin").exists());

        let err = extract_tar_gz_to_dir(
            bytes.as_slice(),
            tmp.path(),
            &TarGzExtractOptions {
                max_files: Some(1),
                ..Default::default()
            },
        )
        .expect_err("max files");
        assert!(matches!(err, ArchiveError::TooManyFiles { limit: 1 }));
    }

    #[test]
    fn selector_can_skip_or_reject_entries() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let bytes = raw_tar_gz(&[
            ("README.md", b"ignore me", tar::EntryType::Regular),
            ("bin/app", b"ok", tar::EntryType::Regular),
        ]);
        let summary =
            extract_tar_gz_with(bytes.as_slice(), &TarGzExtractOptions::default(), |rel| {
                if rel.file_name().and_then(|n| n.to_str()) == Some("app") {
                    Ok(ExtractTarget::Write(tmp.path().join("app")))
                } else {
                    Ok(ExtractTarget::Skip)
                }
            })
            .expect("selective extract");
        assert_eq!(summary.files.len(), 1);
        assert!(tmp.path().join("app").is_file());
        assert!(!tmp.path().join("README.md").exists());

        let bad = raw_tar_gz(&[("data/secret.json", b"{}", tar::EntryType::Regular)]);
        let err = extract_tar_gz_with(bad.as_slice(), &TarGzExtractOptions::default(), |rel| {
            if rel.starts_with("data") {
                return Err(ArchiveError::Rejected {
                    path: rel.display().to_string(),
                    reason: "禁止提取 data/".into(),
                });
            }
            Ok(ExtractTarget::Write(tmp.path().join(rel)))
        })
        .expect_err("rejected data/");
        assert!(matches!(err, ArchiveError::Rejected { .. }));
    }
}
