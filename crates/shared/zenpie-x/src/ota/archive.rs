use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};

use crate::archive::{
    ArchiveError, ExtractTarget, STREAM_CHUNK_BYTES, TarGzExtractOptions, extract_tar_gz_with,
};
#[cfg(any(windows, test))]
use crate::archive::{
    MAX_ZIP_CENTRAL_DIR_BYTES, copy_limited_with_sha256, validate_dir_path, validate_relative_path,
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

fn extract_tar_gz(
    archive_path: &Path,
    expected: &BTreeSet<&str>,
    dest_dir: &Path,
    max_binary_bytes: u64,
) -> Result<Vec<ExtractedBinary>, OtaError> {
    let file = File::open(archive_path).map_err(|e| io_path(archive_path, e))?;
    let mut seen = BTreeSet::new();
    let max_files = expected.len().max(1);
    let options = TarGzExtractOptions {
        max_files: Some(max_files),
        max_file_bytes: Some(max_binary_bytes),
        max_total_bytes: Some(max_binary_bytes.saturating_mul(max_files as u64)),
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

#[cfg(any(windows, test))]
fn read_le<const N: usize>(buf: &[u8], off: usize) -> Result<[u8; N], OtaError> {
    buf.get(off..off + N)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| OtaError::UnsafeArchive("zip 头部越界".into()))
}

#[cfg(any(windows, test))]
fn extract_zip(
    archive_path: &Path,
    expected: &BTreeSet<&str>,
    dest_dir: &Path,
    max_binary_bytes: u64,
) -> Result<Vec<ExtractedBinary>, OtaError> {
    use std::io::{Read, Seek, SeekFrom};

    let io_e = |e: std::io::Error| OtaError::Io(e.to_string());
    let mut file = File::open(archive_path).map_err(|e| io_path(archive_path, e))?;
    let file_len = file.metadata().map_err(io_e)?.len();
    if file_len < 22 {
        return Err(OtaError::UnsafeArchive("zip 文件过短".into()));
    }
    let tail_len = file_len.min(65557) as usize;
    file.seek(SeekFrom::Start(file_len - tail_len as u64))
        .map_err(io_e)?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail).map_err(io_e)?;
    let eocd_pos = (0..=tail.len() - 22)
        .rev()
        .find(|&i| &tail[i..i + 4] == b"PK\x05\x06")
        .ok_or_else(|| OtaError::UnsafeArchive("缺少 zip EOCD 记录".into()))?;
    let entry_count = u16::from_le_bytes(read_le(&tail, eocd_pos + 10)?) as usize;
    let cd_size = u32::from_le_bytes(read_le(&tail, eocd_pos + 12)?) as usize;
    let cd_offset = u32::from_le_bytes(read_le(&tail, eocd_pos + 16)?) as u64;
    if cd_size > MAX_ZIP_CENTRAL_DIR_BYTES {
        return Err(OtaError::SizeLimitExceeded {
            what: "zip 中央目录".into(),
            limit: MAX_ZIP_CENTRAL_DIR_BYTES as u64,
        });
    }
    if cd_offset.saturating_add(cd_size as u64) > file_len {
        return Err(OtaError::UnsafeArchive("zip 中央目录越界".into()));
    }
    file.seek(SeekFrom::Start(cd_offset)).map_err(io_e)?;
    let mut cd = vec![0u8; cd_size];
    file.read_exact(&mut cd).map_err(io_e)?;

    let (mut pos, mut seen, mut out) = (0usize, BTreeSet::new(), Vec::new());
    for _ in 0..entry_count {
        if cd.get(pos..pos + 4) != Some(b"PK\x01\x02") {
            return Err(OtaError::UnsafeArchive("zip 中央目录条目签名无效".into()));
        }
        let method = u16::from_le_bytes(read_le(&cd, pos + 10)?);
        let comp_size = u32::from_le_bytes(read_le(&cd, pos + 20)?) as u64;
        let name_len = u16::from_le_bytes(read_le(&cd, pos + 28)?) as usize;
        let extra_len = u16::from_le_bytes(read_le(&cd, pos + 30)?) as usize;
        let comment_len = u16::from_le_bytes(read_le(&cd, pos + 32)?) as usize;
        let ext_attr = u32::from_le_bytes(read_le(&cd, pos + 38)?);
        let local_off = u32::from_le_bytes(read_le(&cd, pos + 42)?) as u64;
        let name_bytes = cd
            .get(pos + 46..pos + 46 + name_len)
            .ok_or_else(|| OtaError::UnsafeArchive("zip 文件名越界".into()))?;
        let raw = std::str::from_utf8(name_bytes)
            .map_err(|e| OtaError::UnsafeArchive(format!("zip 条目文件名非法：{e}")))?
            .to_string();
        pos += 46 + name_len + extra_len + comment_len;

        if ((ext_attr >> 16) & 0o170000) == 0o120000 {
            return Err(OtaError::UnsafeArchive("zip 归档禁止包含符号链接".into()));
        }
        if raw.ends_with('/') {
            validate_dir_path(&raw).map_err(map_archive_error)?;
            continue;
        }
        let name = validate_relative_path(&raw)
            .map_err(map_archive_error)?
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string)
            .ok_or_else(|| OtaError::UnsafeArchive(format!("归档路径缺少文件名：{raw}")))?;
        if !expected.contains(name.as_str()) {
            continue;
        }
        if !seen.insert(name.clone()) {
            return Err(OtaError::UnsafeArchive(format!(
                "归档包含重复的目标二进制：{name}"
            )));
        }

        let mut lh = [0u8; 30];
        file.seek(SeekFrom::Start(local_off)).map_err(io_e)?;
        file.read_exact(&mut lh)
            .map_err(|e| OtaError::UnsafeArchive(format!("zip 本地头损坏：{e}")))?;
        if &lh[..4] != b"PK\x03\x04" {
            return Err(OtaError::UnsafeArchive("zip 本地头签名无效".into()));
        }
        let data_off = local_off
            + 30
            + u16::from_le_bytes(read_le(&lh, 26)?) as u64
            + u16::from_le_bytes(read_le(&lh, 28)?) as u64;
        if data_off.saturating_add(comp_size) > file_len {
            return Err(OtaError::UnsafeArchive("zip 条目数据越界".into()));
        }
        file.seek(SeekFrom::Start(data_off)).map_err(io_e)?;
        let limited = (&file).take(comp_size);
        let dest = dest_dir.join(&name);
        let (sha256, bytes) = match method {
            0 => copy_limited_with_sha256(limited, &dest, &raw, Some(max_binary_bytes), None, true),
            8 => copy_limited_with_sha256(
                flate2::read::DeflateDecoder::new(limited),
                &dest,
                &raw,
                Some(max_binary_bytes),
                None,
                true,
            ),
            other => {
                return Err(OtaError::UnsafeArchive(format!(
                    "不支持的 zip 压缩方式：{other}"
                )));
            }
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Seek, SeekFrom, Write};

    #[test]
    fn ota_extract_zip_rejects_oversized_central_directory() {
        let dir = std::env::temp_dir().join(format!("zenpie-ota-zip-cd-{}", crate::unique_stamp()));
        fs::create_dir_all(&dir).expect("mkdir");
        let zip_path = dir.join("oversize-cd.zip");
        let cd_size: u32 = (MAX_ZIP_CENTRAL_DIR_BYTES as u32) + 1024;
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
