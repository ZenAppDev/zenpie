use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};

use crate::archive::{
    ArchiveError, ExtractTarget, STREAM_CHUNK_BYTES, TarGzExtractOptions, extract_tar_gz_with,
};
#[cfg(any(windows, test))]
use crate::archive::{copy_limited_with_sha256, validate_dir_path, validate_relative_path};

use super::{AssetFamily, MAX_CHECKSUM_BYTES, OtaError};

pub(crate) const HASH_CHUNK_BYTES: usize = STREAM_CHUNK_BYTES;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedBinary {
    pub name: String,
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: u64,
}

pub fn sha256_file(path: &Path) -> Result<String, OtaError> {
    crate::crypto::sha256_file(path).map_err(|e| OtaError::Io(format!("{}: {e}", path.display())))
}

pub fn parse_checksum_sidecar(
    bytes: &[u8],
    expected_filename: Option<&str>,
) -> Result<String, OtaError> {
    if bytes.len() > MAX_CHECKSUM_BYTES {
        return Err(OtaError::InvalidChecksum(format!(
            "校验文件超过上限（{} > {} 字节）",
            bytes.len(),
            MAX_CHECKSUM_BYTES
        )));
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| OtaError::InvalidChecksum("校验文件不是合法 UTF-8".into()))?;
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .ok_or_else(|| OtaError::InvalidChecksum("校验文件为空".into()))?;
    let mut parts = line.split_whitespace();
    let digest = parts
        .next()
        .ok_or_else(|| OtaError::InvalidChecksum("缺少 SHA-256 摘要".into()))?;
    if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(OtaError::InvalidChecksum(format!(
            "SHA-256 格式不合法：{digest}"
        )));
    }
    if let (Some(want), Some(found)) = (expected_filename, parts.next()) {
        let found_name = found.trim_start_matches('*');
        if found_name != want {
            return Err(OtaError::InvalidChecksum(format!(
                "校验文件名不匹配：期望 {want}，实际 {found_name}"
            )));
        }
    }
    Ok(digest.to_ascii_lowercase())
}

fn map_archive_error(err: ArchiveError) -> OtaError {
    match err {
        ArchiveError::Io(m) => OtaError::Io(m),
        ArchiveError::SizeLimitExceeded { limit, .. } => OtaError::SizeLimitExceeded {
            what: "解压二进制文件".into(),
            limit,
        },
        ArchiveError::Corrupt(m) => OtaError::UnsafeArchive(m),
        ArchiveError::UnsafePath { path, reason } => {
            OtaError::UnsafeArchive(format!("{reason}：{path}"))
        }
        ArchiveError::UnsafeEntryType { path, kind } => {
            OtaError::UnsafeArchive(format!("归档禁止包含{kind}：{path}"))
        }
        ArchiveError::TooManyFiles { limit } => {
            OtaError::UnsafeArchive(format!("归档文件数超过上限（{limit}）"))
        }
        ArchiveError::Rejected { reason, .. } => OtaError::UnsafeArchive(reason),
    }
}

#[cfg(any(windows, test))]
fn validate_entry_path(raw: &str) -> Result<String, OtaError> {
    let rel = validate_relative_path(raw).map_err(map_archive_error)?;
    rel.file_name()
        .and_then(|n| n.to_str())
        .map(ToString::to_string)
        .ok_or_else(|| OtaError::UnsafeArchive(format!("归档路径缺少文件名：{raw}")))
}

pub fn extract_verified_binaries(
    archive_path: &Path,
    is_zip: bool,
    family: AssetFamily,
    os: &str,
    dest_dir: &Path,
    max_binary_bytes: u64,
) -> Result<Vec<ExtractedBinary>, OtaError> {
    let expected: Vec<String> = family.expected_binaries(os);
    let expected_set: BTreeSet<&str> = expected.iter().map(String::as_str).collect();
    fs::create_dir_all(dest_dir)
        .map_err(|e| OtaError::Io(format!("{}: {e}", dest_dir.display())))?;

    let mut extracted = if is_zip {
        #[cfg(any(windows, test))]
        {
            extract_zip(archive_path, &expected_set, dest_dir, max_binary_bytes)?
        }
        #[cfg(not(any(windows, test)))]
        {
            return Err(OtaError::UnsafeArchive(
                "当前平台仅支持 .tar.gz 更新归档".into(),
            ));
        }
    } else {
        extract_tar_gz(archive_path, &expected_set, dest_dir, max_binary_bytes)?
    };

    let found_names: BTreeSet<&str> = extracted.iter().map(|e| e.name.as_str()).collect();
    for want in &expected {
        if !found_names.contains(want.as_str()) {
            return Err(OtaError::UnsafeArchive(format!(
                "归档缺少必需二进制文件：{want}"
            )));
        }
    }
    extracted.sort_by_key(|e| {
        expected
            .iter()
            .position(|w| w == &e.name)
            .unwrap_or(usize::MAX)
    });
    Ok(extracted)
}

fn extract_tar_gz(
    archive_path: &Path,
    expected: &BTreeSet<&str>,
    dest_dir: &Path,
    max_binary_bytes: u64,
) -> Result<Vec<ExtractedBinary>, OtaError> {
    let file = File::open(archive_path)
        .map_err(|e| OtaError::Io(format!("{}: {e}", archive_path.display())))?;
    let mut seen = BTreeSet::new();
    let options = TarGzExtractOptions {
        max_files: None,
        max_file_bytes: Some(max_binary_bytes),
        max_total_bytes: None,
        sync_files: true,
    };
    let summary = extract_tar_gz_with(BufReader::new(file), &options, |rel| {
        let Some(name) = rel.file_name().and_then(|n| n.to_str()) else {
            return Err(ArchiveError::UnsafePath {
                path: rel.display().to_string(),
                reason: "归档路径缺少文件名".into(),
            });
        };
        if !expected.contains(name) {
            return Ok(ExtractTarget::Skip);
        }
        if !seen.insert(name.to_string()) {
            return Err(ArchiveError::Rejected {
                path: rel.display().to_string(),
                reason: format!("归档包含重复的目标二进制：{name}"),
            });
        }
        Ok(ExtractTarget::Write(dest_dir.join(name)))
    })
    .map_err(map_archive_error)?;

    summary
        .files
        .into_iter()
        .map(|f| {
            let name = f
                .rel_path
                .file_name()
                .and_then(|n| n.to_str())
                .map(ToString::to_string)
                .ok_or_else(|| {
                    OtaError::UnsafeArchive(format!("归档路径缺少文件名：{}", f.rel_path.display()))
                })?;
            Ok(ExtractedBinary {
                name,
                path: f.dest_path,
                sha256: f.sha256,
                bytes: f.bytes,
            })
        })
        .collect()
}

#[cfg(any(windows, test))]
fn extract_zip(
    archive_path: &Path,
    expected: &BTreeSet<&str>,
    dest_dir: &Path,
    max_binary_bytes: u64,
) -> Result<Vec<ExtractedBinary>, OtaError> {
    let file = File::open(archive_path)
        .map_err(|e| OtaError::Io(format!("{}: {e}", archive_path.display())))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| OtaError::UnsafeArchive(format!("无法读取 zip 归档：{e}")))?;

    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| OtaError::UnsafeArchive(format!("zip 条目损坏：{e}")))?;
        if entry.is_symlink() {
            return Err(OtaError::UnsafeArchive("zip 归档禁止包含符号链接".into()));
        }
        let raw = entry
            .name()
            .map_err(|e| OtaError::UnsafeArchive(format!("zip 条目文件名非法：{e}")))?
            .into_owned();
        if entry.is_dir() {
            validate_dir_path(&raw).map_err(map_archive_error)?;
            continue;
        }
        let name = validate_entry_path(&raw)?;
        if !expected.contains(name.as_str()) {
            continue;
        }
        if !seen.insert(name.clone()) {
            return Err(OtaError::UnsafeArchive(format!(
                "归档包含重复的目标二进制：{name}"
            )));
        }
        let dest = dest_dir.join(&name);
        let (sha256, bytes) =
            copy_limited_with_sha256(entry, &dest, &raw, Some(max_binary_bytes), None, true)
                .map_err(map_archive_error)?;
        out.push(ExtractedBinary {
            name,
            path: dest,
            sha256,
            bytes,
        });
    }
    Ok(out)
}
