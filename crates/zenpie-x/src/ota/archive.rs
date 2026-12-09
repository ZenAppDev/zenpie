//! OTA 归档校验与安全解压（04-cicd-ota.md §5.3）。
//!
//! 全部纯 Rust（`sha2` + `tar`/`flate2` + `zip`）；拒绝路径穿越、符号链接、硬链接、
//! 盘符注入、非白名单可执行文件，并按实际写入字节数拦截压缩炸弹。

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};

use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};

use super::{AssetFamily, MAX_CHECKSUM_BYTES, OtaError};

/// 流式哈希缓冲区大小（64 KiB，04-cicd-ota.md §5.3）。
pub(crate) const HASH_CHUNK_BYTES: usize = 64 * 1024;

/// 单个解压出的目标二进制文件及其 SHA-256。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedBinary {
    /// 逻辑二进制名（如 `zenpie-desktop`、`zenpied.exe`）。
    pub name: String,
    /// 解压落盘路径（临时目录内）。
    pub path: PathBuf,
    /// 流式计算出的 64 位小写十六进制 SHA-256。
    pub sha256: String,
    /// 实际写入字节数。
    pub bytes: u64,
}

/// 流式计算文件 SHA-256（64 KiB 分块，零整包内存驻留）。
pub fn sha256_file(path: &Path) -> Result<String, OtaError> {
    let file = File::open(path).map_err(|e| OtaError::Io(format!("{}: {e}", path.display())))?;
    let mut reader = BufReader::with_capacity(HASH_CHUNK_BYTES, file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; HASH_CHUNK_BYTES];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| OtaError::Io(format!("{}: {e}", path.display())))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

/// 将 32 字节摘要转为 64 位小写十六进制字符串。
pub(crate) fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// 解析 `.sha256` sidecar（格式：`<64位十六进制>  <filename>` 或纯 64 位十六进制）。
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

/// 校验归档条目路径安全，并返回末级文件名（用于白名单匹配）。
fn validate_entry_path(raw: &str) -> Result<String, OtaError> {
    if raw.is_empty() {
        return Err(OtaError::UnsafeArchive("归档包含空路径".into()));
    }
    if raw.contains('\\') || raw.contains(':') || raw.contains('\0') {
        return Err(OtaError::UnsafeArchive(format!(
            "归档路径包含禁止字符：{raw}"
        )));
    }
    if raw.starts_with('/') {
        return Err(OtaError::UnsafeArchive(format!("归档包含绝对路径：{raw}")));
    }
    let path = Path::new(raw);
    let mut last_name: Option<String> = None;
    for comp in path.components() {
        match comp {
            Component::Normal(os) => {
                let s = os
                    .to_str()
                    .ok_or_else(|| OtaError::UnsafeArchive(format!("非 UTF-8 路径：{raw}")))?;
                last_name = Some(s.to_string());
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(OtaError::UnsafeArchive(format!("归档包含越界路径：{raw}")));
            }
        }
    }
    last_name.ok_or_else(|| OtaError::UnsafeArchive(format!("归档路径缺少文件名：{raw}")))
}

/// 流式拷贝到磁盘，同时计算 SHA-256 并强制校验实际写入字节上限（防压缩炸弹）。
fn copy_limited_with_sha256(
    mut reader: impl Read,
    dest: &Path,
    max_bytes: u64,
) -> Result<(String, u64), OtaError> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| OtaError::Io(format!("{}: {e}", parent.display())))?;
    }
    let file = File::create(dest).map_err(|e| OtaError::Io(format!("{}: {e}", dest.display())))?;
    let mut writer = BufWriter::with_capacity(HASH_CHUNK_BYTES, file);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; HASH_CHUNK_BYTES];
    let mut total: u64 = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| OtaError::UnsafeArchive(format!("解压读取失败：{e}")))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            // Windows 上必须先释放文件写入句柄，否则 remove_file 会因共享锁静默失败
            drop(writer);
            let _ = fs::remove_file(dest);
            return Err(OtaError::SizeLimitExceeded {
                what: "解压二进制文件".into(),
                limit: max_bytes,
            });
        }
        hasher.update(&buf[..n]);
        writer
            .write_all(&buf[..n])
            .map_err(|e| OtaError::Io(format!("{}: {e}", dest.display())))?;
    }
    writer
        .flush()
        .map_err(|e| OtaError::Io(format!("{}: {e}", dest.display())))?;
    writer
        .into_inner()
        .map_err(|e| OtaError::Io(format!("{}: {}", dest.display(), e.error())))?
        .sync_all()
        .map_err(|e| OtaError::Io(format!("{}: {e}", dest.display())))?;
    Ok((hex_lower(&hasher.finalize()), total))
}

/// 从已校验归档（`.tar.gz` 或 `.zip`）安全提取白名单目标二进制并计算第 2 重 SHA-256。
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
        extract_zip(archive_path, &expected_set, dest_dir, max_binary_bytes)?
    } else {
        extract_tar_gz(archive_path, &expected_set, dest_dir, max_binary_bytes)?
    };

    // 确认白名单内的全部目标二进制均已找到（桌面套件必须同时含 zenpie-desktop 与 zenpied）
    let found_names: BTreeSet<&str> = extracted.iter().map(|e| e.name.as_str()).collect();
    for want in &expected {
        if !found_names.contains(want.as_str()) {
            return Err(OtaError::UnsafeArchive(format!(
                "归档缺少必需二进制文件：{want}"
            )));
        }
    }
    // 按 family 约定顺序排序，确保替换顺序确定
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
    let gz = GzDecoder::new(BufReader::new(file));
    let mut archive = tar::Archive::new(gz);
    let entries = archive
        .entries()
        .map_err(|e| OtaError::UnsafeArchive(format!("无法读取 tar 归档：{e}")))?;

    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| OtaError::UnsafeArchive(format!("tar 条目损坏：{e}")))?;
        let kind = entry.header().entry_type();
        if kind.is_symlink() || kind.is_hard_link() {
            return Err(OtaError::UnsafeArchive(
                "归档禁止包含符号链接或硬链接".into(),
            ));
        }
        let raw_bytes = entry.path_bytes();
        let raw = std::str::from_utf8(&raw_bytes)
            .map_err(|_| OtaError::UnsafeArchive("tar 条目路径不是合法 UTF-8".into()))?;
        if kind.is_dir() {
            // 目录条目也做路径穿越检查
            let trimmed = raw.trim_end_matches('/');
            if !trimmed.is_empty() {
                let _ = validate_entry_path(trimmed)?;
            }
            continue;
        }
        let name = validate_entry_path(raw)?;
        if !kind.is_file() {
            return Err(OtaError::UnsafeArchive(format!(
                "归档包含非普通文件条目：{raw}"
            )));
        }
        if !expected.contains(name.as_str()) {
            continue;
        }
        if !seen.insert(name.clone()) {
            return Err(OtaError::UnsafeArchive(format!(
                "归档包含重复的目标二进制：{name}"
            )));
        }
        let dest = dest_dir.join(&name);
        let (sha256, bytes) = copy_limited_with_sha256(entry, &dest, max_binary_bytes)?;
        out.push(ExtractedBinary {
            name,
            path: dest,
            sha256,
            bytes,
        });
    }
    Ok(out)
}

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
            let trimmed = raw.trim_end_matches('/');
            if !trimmed.is_empty() {
                let _ = validate_entry_path(trimmed)?;
            }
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
        let (sha256, bytes) = copy_limited_with_sha256(entry, &dest, max_binary_bytes)?;
        out.push(ExtractedBinary {
            name,
            path: dest,
            sha256,
            bytes,
        });
    }
    Ok(out)
}

/// 辅助：检查读取并哈希内存字节（仅用于内部校验与测试）。
#[allow(dead_code)]
pub(crate) fn sha256_bytes(bytes: &[u8]) -> String {
    hex_lower(&Sha256::digest(bytes))
}

/// 把 `io::Error` 映射为 `OtaError::Io`。
#[allow(dead_code)]
pub(crate) fn map_io(path: &Path, e: io::Error) -> OtaError {
    OtaError::Io(format!("{}: {e}", path.display()))
}
