use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};

#[cfg(any(windows, test))]
use crate::archive::extract_zip_with;
use crate::archive::{
    ArchiveError, ExtractOptions, ExtractSummary, ExtractTarget, STREAM_CHUNK_BYTES,
    extract_tar_gz_with,
};

use super::{AssetFamily, MAX_CHECKSUM_BYTES, OtaError, io_path};

pub(crate) const HASH_CHUNK_BYTES: usize = STREAM_CHUNK_BYTES;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedBinary {
    pub name: String,
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: u64,
}

pub fn sha256_file(path: &Path) -> Result<String, OtaError> {
    crate::crypto::sha256_file(path).map_err(|e| io_path(path, e))
}

pub fn parse_checksum_sidecar(
    bytes: &[u8],
    expected_filename: Option<&str>,
) -> Result<String, OtaError> {
    if bytes.len() > MAX_CHECKSUM_BYTES {
        return Err(OtaError::InvalidChecksum(format!(
            "校验文件超过上限（{} > {MAX_CHECKSUM_BYTES} 字节）",
            bytes.len()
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
    if !crate::is_sha256_hex(digest) {
        return Err(OtaError::InvalidChecksum(format!(
            "SHA-256 格式不合法：{digest}"
        )));
    }
    if let (Some(want), Some(found)) = (expected_filename, parts.next()) {
        let name = found.trim_start_matches('*');
        if name != want {
            return Err(OtaError::InvalidChecksum(format!(
                "校验文件名不匹配：期望 {want}，实际 {name}"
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

pub fn extract_verified_binaries(
    archive_path: &Path,
    is_zip: bool,
    family: AssetFamily,
    os: &str,
    dest_dir: &Path,
    max_binary_bytes: u64,
) -> Result<Vec<ExtractedBinary>, OtaError> {
    let expected = family.expected_binaries(os);
    let expected_set: BTreeSet<&str> = expected.iter().map(String::as_str).collect();
    fs::create_dir_all(dest_dir).map_err(|e| io_path(dest_dir, e))?;
    let mut extracted = if is_zip {
        #[cfg(windows)]
        {
            extract_zip(archive_path, &expected_set, dest_dir, max_binary_bytes)?
        }
        #[cfg(not(windows))]
        {
            return Err(OtaError::UnsafeArchive(
                "当前平台仅支持 .tar.gz 更新归档".into(),
            ));
        }
    } else {
        extract_tar_gz(archive_path, &expected_set, dest_dir, max_binary_bytes)?
    };
    let found: BTreeSet<&str> = extracted.iter().map(|e| e.name.as_str()).collect();
    for want in &expected {
        if !found.contains(want.as_str()) {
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

fn ota_extract_options(expected: &BTreeSet<&str>, max_binary_bytes: u64) -> ExtractOptions {
    let max_files = expected.len().max(1);
    ExtractOptions {
        max_files: Some(max_files),
        max_file_bytes: Some(max_binary_bytes),
        max_total_bytes: Some(max_binary_bytes.saturating_mul(max_files as u64)),
        sync_files: true,
    }
}

fn select_expected_binary(
    rel: &Path,
    expected: &BTreeSet<&str>,
    dest_dir: &Path,
    seen: &mut BTreeSet<String>,
) -> Result<ExtractTarget, ArchiveError> {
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
}

fn summary_to_binaries(summary: ExtractSummary) -> Result<Vec<ExtractedBinary>, OtaError> {
    summary
        .files
        .into_iter()
        .map(|f| {
            let name = f
                .rel_path
                .file_name()
                .and_then(|n| n.to_str())
                .map(str::to_string)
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

fn extract_tar_gz(
    archive_path: &Path,
    expected: &BTreeSet<&str>,
    dest_dir: &Path,
    max_binary_bytes: u64,
) -> Result<Vec<ExtractedBinary>, OtaError> {
    let file = File::open(archive_path).map_err(|e| io_path(archive_path, e))?;
    let mut seen = BTreeSet::new();
    let options = ota_extract_options(expected, max_binary_bytes);
    let summary = extract_tar_gz_with(BufReader::new(file), &options, |rel| {
        select_expected_binary(rel, expected, dest_dir, &mut seen)
    })
    .map_err(map_archive_error)?;
    summary_to_binaries(summary)
}

#[cfg(any(windows, test))]
fn extract_zip(
    archive_path: &Path,
    expected: &BTreeSet<&str>,
    dest_dir: &Path,
    max_binary_bytes: u64,
) -> Result<Vec<ExtractedBinary>, OtaError> {
    let mut seen = BTreeSet::new();
    let options = ota_extract_options(expected, max_binary_bytes);
    let summary = extract_zip_with(archive_path, &options, |rel| {
        select_expected_binary(rel, expected, dest_dir, &mut seen)
    })
    .map_err(map_archive_error)?;
    summary_to_binaries(summary)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom, Write};

    #[test]
    fn f5_ota_extract_zip_enforces_central_directory_and_explicit_bounds() {
        let dir = std::env::temp_dir().join(format!("zenpie-f5-otazip-{}", crate::unique_stamp()));
        fs::create_dir_all(&dir).expect("mkdir");
        let zip_path = dir.join("oversize-cd.zip");
        let cd_size: u32 = (crate::archive::MAX_ZIP_CENTRAL_DIR_BYTES as u32) + 1024;
        let mut f = File::create(&zip_path).expect("create");
        f.set_len(u64::from(cd_size) + 22).expect("len");
        f.seek(SeekFrom::Start(u64::from(cd_size))).expect("seek");
        let mut eocd = [0u8; 22];
        eocd[0..4].copy_from_slice(b"PK\x05\x06");
        eocd[10..12].copy_from_slice(&1u16.to_le_bytes());
        eocd[12..16].copy_from_slice(&cd_size.to_le_bytes());
        eocd[16..20].copy_from_slice(&0u32.to_le_bytes());
        f.write_all(&eocd).expect("write eocd");
        drop(f);

        let expected = BTreeSet::from(["zenpie.exe"]);
        let err = extract_zip(&zip_path, &expected, &dir, 1024)
            .expect_err("OTA zip extraction must reject >16 MiB central directory");
        let _ = fs::remove_dir_all(&dir);
        assert!(
            matches!(err, OtaError::SizeLimitExceeded { .. }),
            "expected SizeLimitExceeded, got {err:?}"
        );
    }
}
