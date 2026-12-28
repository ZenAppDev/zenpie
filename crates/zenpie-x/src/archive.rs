use std::fs::{self, File};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use flate2::Compression;
use flate2::read::{DeflateDecoder, GzDecoder};
use flate2::write::GzEncoder;

use crate::crypto::Sha256Hasher;
pub use crate::crypto::hex_lower;

pub const STREAM_CHUNK_BYTES: usize = 64 * 1024;
pub const DEFAULT_MAX_TAR_RECORDS: usize = 16_384;
pub const DEFAULT_MAX_DECOMPRESSED_STREAM_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_ZIP_CENTRAL_DIR_BYTES: usize = 16 * 1024 * 1024;
const TAR_BLOCK: usize = 512;

#[derive(Debug)]
#[non_exhaustive]
pub enum ArchiveError {
    Io(String),
    Corrupt(String),
    UnsafePath { path: String, reason: String },
    UnsafeEntryType { path: String, kind: &'static str },
    TooManyFiles { limit: usize },
    SizeLimitExceeded { path: String, limit: u64 },
    Rejected { path: String, reason: String },
}

impl std::fmt::Display for ArchiveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(v0) => write!(f, "归档 IO 失败：{v0}"),
            Self::Corrupt(v0) => write!(f, "归档损坏：{v0}"),
            Self::UnsafePath { path, reason } => write!(f, "归档路径 `{path}` 不安全：{reason}"),
            Self::UnsafeEntryType { path, kind } => {
                write!(f, "归档条目 `{path}` 为禁止类型（{kind}）")
            }
            Self::TooManyFiles { limit } => write!(f, "归档文件数超过上限（{limit}）"),
            Self::SizeLimitExceeded { path, limit } => {
                write!(f, "归档条目 `{path}` 解压超过上限（{limit} 字节）")
            }
            Self::Rejected { reason, .. } => write!(f, "{reason}"),
        }
    }
}

impl std::error::Error for ArchiveError {}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtractOptions {
    pub max_files: Option<usize>,
    pub max_file_bytes: Option<u64>,
    pub max_total_bytes: Option<u64>,
    pub sync_files: bool,
}

pub type TarGzExtractOptions = ExtractOptions;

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

fn unsafe_path(path: &str, reason: &str) -> ArchiveError {
    ArchiveError::UnsafePath {
        path: path.to_string(),
        reason: reason.into(),
    }
}

fn io_path(path: &Path, err: impl std::fmt::Display) -> ArchiveError {
    ArchiveError::Io(format!("{}: {err}", path.display()))
}

fn check_raw_path(raw: &str) -> Result<(), ArchiveError> {
    if raw.contains('\\') || raw.contains(':') || raw.contains('\0') {
        return Err(unsafe_path(raw, "归档路径包含禁止字符"));
    }
    if raw.starts_with('/') {
        return Err(unsafe_path(raw, "归档包含绝对路径"));
    }
    Ok(())
}

pub fn validate_relative_path(raw: &str) -> Result<PathBuf, ArchiveError> {
    if raw.is_empty() {
        return Err(unsafe_path(raw, "归档包含空路径"));
    }
    check_raw_path(raw)?;
    let mut normalized = PathBuf::new();
    for comp in Path::new(raw).components() {
        match comp {
            Component::Normal(part) => normalized.push(part),
            Component::CurDir => {}
            _ => return Err(unsafe_path(raw, "归档包含越界路径")),
        }
    }
    if normalized.as_os_str().is_empty() {
        return Err(unsafe_path(raw, "归档路径缺少文件名"));
    }
    Ok(normalized)
}

pub fn validate_dir_path(raw: &str) -> Result<(), ArchiveError> {
    check_raw_path(raw)?;
    let trimmed = raw.trim_end_matches('/');
    if !trimmed.is_empty() && trimmed != "." {
        validate_relative_path(trimmed)?;
    }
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
    if let Some(parent) = dest.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| io_path(parent, e))?;
    }
    let file = File::create(dest).map_err(|e| io_path(dest, e))?;
    let mut writer = BufWriter::with_capacity(STREAM_CHUNK_BYTES, file);
    let mut hasher = Sha256Hasher::new();
    let mut buf = [0u8; STREAM_CHUNK_BYTES];
    let mut written = 0u64;
    let effective_limit = match (max_file_bytes, remaining_total_bytes) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| ArchiveError::Corrupt(format!("解压读取失败：{e}")))?;
        if n == 0 {
            break;
        }
        written = written.saturating_add(n as u64);
        if let Some(limit) = effective_limit
            && written > limit
        {
            drop(writer);
            let _ = fs::remove_file(dest);
            return Err(ArchiveError::SizeLimitExceeded {
                path: entry_label.to_string(),
                limit,
            });
        }
        hasher.update(&buf[..n]);
        writer.write_all(&buf[..n]).map_err(|e| io_path(dest, e))?;
    }
    writer.flush().map_err(|e| io_path(dest, e))?;
    if sync {
        writer
            .into_inner()
            .map_err(|e| io_path(dest, e.error()))?
            .sync_all()
            .map_err(|e| io_path(dest, e))?;
    }
    Ok((hasher.finalize_hex(), written))
}

pub fn extract_tar_gz_with<R, F>(
    mut reader: R,
    options: &ExtractOptions,
    mut select: F,
) -> Result<ExtractSummary, ArchiveError>
where
    R: Read,
    F: FnMut(&Path) -> Result<ExtractTarget, ArchiveError>,
{
    extract_tar_gz_with_dyn(&mut reader, options, &mut select)
}

fn read_le<const N: usize>(buf: &[u8], off: usize) -> Result<[u8; N], ArchiveError> {
    buf.get(off..off + N)
        .and_then(|s| s.try_into().ok())
        .ok_or_else(|| ArchiveError::Corrupt("zip 头部越界".into()))
}

fn read_zip_directory(file: &mut File, file_len: u64) -> Result<(usize, Vec<u8>), ArchiveError> {
    let io_e = |e: std::io::Error| ArchiveError::Io(e.to_string());
    if file_len < 22 {
        return Err(ArchiveError::Corrupt("zip 文件过短".into()));
    }
    let tail_len = file_len.min(65557) as usize;
    file.seek(SeekFrom::Start(file_len - tail_len as u64))
        .map_err(io_e)?;
    let mut tail = vec![0u8; tail_len];
    file.read_exact(&mut tail).map_err(io_e)?;
    let end = (0..=tail.len() - 22)
        .rev()
        .find(|&i| &tail[i..i + 4] == b"PK\x05\x06")
        .ok_or_else(|| ArchiveError::Corrupt("缺少 zip EOCD 记录".into()))?;
    let entries = u16::from_le_bytes(read_le(&tail, end + 10)?) as usize;
    let size = u32::from_le_bytes(read_le(&tail, end + 12)?) as usize;
    let offset = u32::from_le_bytes(read_le(&tail, end + 16)?) as u64;
    if size > MAX_ZIP_CENTRAL_DIR_BYTES {
        return Err(ArchiveError::SizeLimitExceeded {
            path: "<zip-central-directory>".into(),
            limit: MAX_ZIP_CENTRAL_DIR_BYTES as u64,
        });
    }
    if offset.saturating_add(size as u64) > file_len {
        return Err(ArchiveError::Corrupt("zip 中央目录越界".into()));
    }
    file.seek(SeekFrom::Start(offset)).map_err(io_e)?;
    let mut directory = vec![0u8; size];
    file.read_exact(&mut directory).map_err(io_e)?;
    Ok((entries, directory))
}

/// Like `extract_tar_gz_with`, for a zip file. Refuses symbolic links.
pub fn extract_zip_with<F>(
    archive_path: &Path,
    options: &ExtractOptions,
    mut select: F,
) -> Result<ExtractSummary, ArchiveError>
where
    F: FnMut(&Path) -> Result<ExtractTarget, ArchiveError>,
{
    let io_e = |e: std::io::Error| ArchiveError::Io(e.to_string());
    let mut file = File::open(archive_path).map_err(|e| io_path(archive_path, e))?;
    let file_len = file.metadata().map_err(io_e)?.len();
    let (entries, directory) = read_zip_directory(&mut file, file_len)?;

    let mut summary = ExtractSummary::default();
    let mut pos = 0usize;
    for _ in 0..entries {
        if directory.get(pos..pos + 4) != Some(b"PK\x01\x02") {
            return Err(ArchiveError::Corrupt("zip 中央目录条目签名无效".into()));
        }
        let method = u16::from_le_bytes(read_le(&directory, pos + 10)?);
        let comp_size = u32::from_le_bytes(read_le(&directory, pos + 20)?) as u64;
        let name_len = u16::from_le_bytes(read_le(&directory, pos + 28)?) as usize;
        let extra_len = u16::from_le_bytes(read_le(&directory, pos + 30)?) as usize;
        let comment_len = u16::from_le_bytes(read_le(&directory, pos + 32)?) as usize;
        let ext_attr = u32::from_le_bytes(read_le(&directory, pos + 38)?);
        let local_off = u32::from_le_bytes(read_le(&directory, pos + 42)?) as u64;
        let name_bytes = directory
            .get(pos + 46..pos + 46 + name_len)
            .ok_or_else(|| ArchiveError::Corrupt("zip 文件名越界".into()))?;
        let raw = std::str::from_utf8(name_bytes)
            .map_err(|e| ArchiveError::Corrupt(format!("zip 条目文件名非法：{e}")))?;
        pos += 46 + name_len + extra_len + comment_len;

        if ((ext_attr >> 16) & 0o170000) == 0o120000 {
            return Err(ArchiveError::UnsafeEntryType {
                path: raw.into(),
                kind: "符号链接",
            });
        }
        if raw.ends_with('/') {
            validate_dir_path(raw)?;
            continue;
        }
        let rel_path = validate_relative_path(raw)?;
        let ExtractTarget::Write(dest_path) = select(&rel_path)? else {
            continue;
        };
        if let Some(limit) = options.max_files
            && summary.files.len() >= limit
        {
            return Err(ArchiveError::TooManyFiles { limit });
        }

        let mut local = [0u8; 30];
        file.seek(SeekFrom::Start(local_off)).map_err(io_e)?;
        file.read_exact(&mut local)
            .map_err(|e| ArchiveError::Corrupt(format!("zip 本地头损坏：{e}")))?;
        if &local[..4] != b"PK\x03\x04" {
            return Err(ArchiveError::Corrupt("zip 本地头签名无效".into()));
        }
        let data_off = local_off
            + 30
            + u16::from_le_bytes(read_le(&local, 26)?) as u64
            + u16::from_le_bytes(read_le(&local, 28)?) as u64;
        if data_off.saturating_add(comp_size) > file_len {
            return Err(ArchiveError::Corrupt("zip 条目数据越界".into()));
        }
        file.seek(SeekFrom::Start(data_off)).map_err(io_e)?;
        let packed = (&file).take(comp_size);
        let mut reader: Box<dyn Read + '_> = match method {
            0 => Box::new(packed),
            8 => Box::new(DeflateDecoder::new(packed)),
            other => {
                return Err(ArchiveError::Corrupt(format!(
                    "不支持的 zip 压缩方式：{other}"
                )));
            }
        };
        let left = options
            .max_total_bytes
            .map(|max| max.saturating_sub(summary.total_bytes));
        let (sha256, bytes) = copy_limited_with_sha256(
            &mut reader,
            &dest_path,
            raw,
            options.max_file_bytes,
            left,
            options.sync_files,
        )?;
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

fn tar_pad(size: u64) -> u64 {
    (TAR_BLOCK as u64 - (size % TAR_BLOCK as u64)) % TAR_BLOCK as u64
}

fn tar_field_str(buf: &[u8]) -> &[u8] {
    &buf[..buf.iter().position(|&b| b == 0).unwrap_or(buf.len())]
}

fn parse_tar_octal(buf: &[u8]) -> Result<u64, ArchiveError> {
    if buf.first().is_some_and(|&b| b & 0x80 != 0) {
        let val = buf[1..].iter().fold(u128::from(buf[0] & 0x7f), |acc, &b| {
            (acc << 8) | u128::from(b)
        });
        return u64::try_from(val)
            .map_err(|_| ArchiveError::Corrupt("tar 数值字段超出 u64".into()));
    }
    let mut val = 0u64;
    for b in buf
        .iter()
        .copied()
        .skip_while(|b| matches!(b, b' ' | 0))
        .take_while(|b| !matches!(b, b' ' | 0))
    {
        if !(b'0'..=b'7').contains(&b) {
            return Err(ArchiveError::Corrupt("tar 八进制字段无效".into()));
        }
        val = val
            .checked_mul(8)
            .and_then(|v| v.checked_add(u64::from(b - b'0')))
            .ok_or_else(|| ArchiveError::Corrupt("tar 数值字段溢出".into()))?;
    }
    Ok(val)
}

fn verify_tar_checksum(block: &[u8; TAR_BLOCK]) -> Result<(), ArchiveError> {
    let expected = parse_tar_octal(&block[148..156])?;
    let (mut usum, mut ssum) = (0u64, 0i64);
    for (i, &b) in block.iter().enumerate() {
        let v = if (148..156).contains(&i) { b' ' } else { b };
        usum += u64::from(v);
        ssum += i64::from(v as i8);
    }
    if usum == expected || ssum == expected as i64 {
        Ok(())
    } else {
        Err(ArchiveError::Corrupt("tar 头部校验和不匹配".into()))
    }
}

fn read_tar_block(reader: &mut dyn Read) -> Result<Option<[u8; TAR_BLOCK]>, ArchiveError> {
    let mut block = [0u8; TAR_BLOCK];
    let mut read = 0usize;
    while read < TAR_BLOCK {
        let n = reader
            .read(&mut block[read..])
            .map_err(|e| ArchiveError::Corrupt(format!("无法读取 tar 归档：{e}")))?;
        if n == 0 {
            return if read == 0 {
                Ok(None)
            } else {
                Err(ArchiveError::Corrupt("tar 头部截断".into()))
            };
        }
        read += n;
    }
    Ok(Some(block))
}

fn skip_tar_bytes(reader: &mut dyn Read, mut remaining: u64) -> Result<(), ArchiveError> {
    let mut scratch = [0u8; 4096];
    while remaining > 0 {
        let take = remaining.min(scratch.len() as u64) as usize;
        let n = reader
            .read(&mut scratch[..take])
            .map_err(|e| ArchiveError::Corrupt(format!("tar 数据读取失败：{e}")))?;
        if n == 0 {
            return Err(ArchiveError::Corrupt("tar 条目数据截断".into()));
        }
        remaining -= n as u64;
    }
    Ok(())
}

fn read_tar_meta_bytes(reader: &mut dyn Read, size: u64) -> Result<Vec<u8>, ArchiveError> {
    if size > 1024 * 1024 {
        return Err(ArchiveError::Corrupt("tar 扩展头过大".into()));
    }
    let mut out = vec![0u8; size as usize];
    reader
        .read_exact(&mut out)
        .map_err(|e| ArchiveError::Corrupt(format!("tar 扩展头读取失败：{e}")))?;
    skip_tar_bytes(reader, tar_pad(size))?;
    Ok(out)
}

fn parse_pax_records(data: &[u8], path: &mut Option<Vec<u8>>, size: &mut Option<u64>) {
    let mut pos = 0usize;
    while pos < data.len() {
        let Some(sp) = data[pos..].iter().position(|&b| b == b' ') else {
            break;
        };
        let Ok(rec_len) = std::str::from_utf8(&data[pos..pos + sp])
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or(())
        else {
            break;
        };
        if rec_len == 0 || pos + rec_len > data.len() || sp + 1 >= rec_len {
            break;
        }
        let body = &data[pos + sp + 1..pos + rec_len];
        let body = body.strip_suffix(b"\n").unwrap_or(body);
        if let Some(eq) = body.iter().position(|&b| b == b'=') {
            let (key, val) = (&body[..eq], &body[eq + 1..]);
            if key == b"path" {
                *path = Some(val.to_vec());
            } else if key == b"size"
                && let Ok(n) = std::str::from_utf8(val)
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .ok_or(())
            {
                *size = Some(n);
            }
        }
        pos += rec_len;
    }
}

fn tar_header_path(block: &[u8; TAR_BLOCK]) -> Vec<u8> {
    let name = tar_field_str(&block[0..100]);
    let prefix = if &block[257..263] == b"ustar\0" || &block[257..263] == b"ustar " {
        tar_field_str(&block[345..500])
    } else {
        &[]
    };
    if prefix.is_empty() {
        name.to_vec()
    } else {
        [prefix, b"/", name].concat()
    }
}

fn write_tar_octal(dst: &mut [u8], val: u64) {
    let width = dst.len() - 1;
    let s = format!("{val:0width$o}");
    let bytes = s.as_bytes();
    let n = bytes.len().min(width);
    dst[..n].copy_from_slice(&bytes[bytes.len() - n..]);
    dst[width] = 0;
}

fn write_io(out: &mut impl Write, data: &[u8]) -> Result<(), ArchiveError> {
    out.write_all(data)
        .map_err(|e| ArchiveError::Io(e.to_string()))
}

fn write_tar_header(
    out: &mut impl Write,
    name: &[u8],
    mode: u32,
    size: u64,
    typeflag: u8,
) -> Result<(), ArchiveError> {
    let mut h = [0u8; TAR_BLOCK];
    let nlen = name.len().min(100);
    h[..nlen].copy_from_slice(&name[..nlen]);
    write_tar_octal(&mut h[100..108], u64::from(mode));
    write_tar_octal(&mut h[124..136], size);
    h[148..156].fill(b' ');
    h[156] = typeflag;
    h[257..265].copy_from_slice(b"ustar  \0");
    let cksum: u64 = h.iter().map(|&b| u64::from(b)).sum();
    h[148..156].copy_from_slice(format!("{cksum:06o}\0 ").as_bytes());
    write_io(out, &h)
}

fn write_tar_padding(out: &mut impl Write, size: usize) -> Result<(), ArchiveError> {
    let pad = tar_pad(size as u64) as usize;
    if pad > 0 {
        write_io(out, &[0u8; TAR_BLOCK][..pad])?;
    }
    Ok(())
}

fn max_tar_records(options: &ExtractOptions) -> usize {
    options.max_files.map_or(DEFAULT_MAX_TAR_RECORDS, |f| {
        f.saturating_mul(2).max(DEFAULT_MAX_TAR_RECORDS)
    })
}

fn max_tar_stream_bytes(options: &ExtractOptions) -> u64 {
    let overhead_entries = options.max_files.unwrap_or(DEFAULT_MAX_TAR_RECORDS) as u64;
    let header_overhead = overhead_entries
        .saturating_mul(4 * TAR_BLOCK as u64)
        .min(64 * 1024 * 1024);
    match (options.max_total_bytes, options.max_file_bytes) {
        (Some(total), _) => total
            .saturating_add(header_overhead)
            .saturating_add(64 * 1024),
        (None, Some(file)) => file
            .saturating_mul(2)
            .max(DEFAULT_MAX_DECOMPRESSED_STREAM_BYTES),
        (None, None) => DEFAULT_MAX_DECOMPRESSED_STREAM_BYTES,
    }
}

fn check_stream_limit<R>(
    decoder: &std::io::Take<R>,
    max_stream_bytes: u64,
    path: &str,
) -> Result<(), ArchiveError> {
    if decoder.limit() == 0 {
        return Err(ArchiveError::SizeLimitExceeded {
            path: path.to_string(),
            limit: max_stream_bytes,
        });
    }
    Ok(())
}

#[inline(never)]
fn extract_tar_gz_with_dyn(
    reader: &mut dyn Read,
    options: &ExtractOptions,
    select: &mut dyn FnMut(&Path) -> Result<ExtractTarget, ArchiveError>,
) -> Result<ExtractSummary, ArchiveError> {
    let max_stream_bytes = max_tar_stream_bytes(options);
    let max_records = max_tar_records(options);
    let mut decoder = GzDecoder::new(reader).take(max_stream_bytes.saturating_add(1));
    let mut summary = ExtractSummary::default();
    let mut records = 0usize;
    let mut gnu_long_name: Option<Vec<u8>> = None;
    let mut pax_path: Option<Vec<u8>> = None;
    let mut global_pax_path: Option<Vec<u8>> = None;
    let (mut pax_size, mut global_pax_size): (Option<u64>, Option<u64>) = (None, None);

    loop {
        let block = match read_tar_block(&mut decoder) {
            Ok(Some(b)) => {
                check_stream_limit(&decoder, max_stream_bytes, "<archive>")?;
                b
            }
            Ok(None) => {
                check_stream_limit(&decoder, max_stream_bytes, "<archive>")?;
                break;
            }
            Err(e) => {
                check_stream_limit(&decoder, max_stream_bytes, "<archive>")?;
                return Err(e);
            }
        };
        if block.iter().all(|&b| b == 0) {
            break;
        }
        records += 1;
        if records > max_records {
            return Err(ArchiveError::TooManyFiles { limit: max_records });
        }
        verify_tar_checksum(&block)?;
        let header_size = parse_tar_octal(&block[124..136])?;
        let typeflag = block[156];
        match typeflag {
            b'L' => {
                let mut raw = match read_tar_meta_bytes(&mut decoder, header_size) {
                    Ok(v) => v,
                    Err(e) => {
                        check_stream_limit(&decoder, max_stream_bytes, "<long-name>")?;
                        return Err(e);
                    }
                };
                check_stream_limit(&decoder, max_stream_bytes, "<long-name>")?;
                while raw.last() == Some(&0) {
                    raw.pop();
                }
                gnu_long_name = Some(raw);
                continue;
            }
            b'x' => {
                let raw = match read_tar_meta_bytes(&mut decoder, header_size) {
                    Ok(v) => v,
                    Err(e) => {
                        check_stream_limit(&decoder, max_stream_bytes, "<pax-header>")?;
                        return Err(e);
                    }
                };
                check_stream_limit(&decoder, max_stream_bytes, "<pax-header>")?;
                parse_pax_records(&raw, &mut pax_path, &mut pax_size);
                continue;
            }
            b'g' => {
                let raw = match read_tar_meta_bytes(&mut decoder, header_size) {
                    Ok(v) => v,
                    Err(e) => {
                        check_stream_limit(&decoder, max_stream_bytes, "<global-pax-header>")?;
                        return Err(e);
                    }
                };
                check_stream_limit(&decoder, max_stream_bytes, "<global-pax-header>")?;
                parse_pax_records(&raw, &mut global_pax_path, &mut global_pax_size);
                continue;
            }
            _ => {}
        }

        let raw_bytes = pax_path
            .take()
            .or_else(|| gnu_long_name.take())
            .or_else(|| global_pax_path.clone())
            .unwrap_or_else(|| tar_header_path(&block));
        let entry_size = pax_size.take().or(global_pax_size).unwrap_or(header_size);
        let pad = tar_pad(entry_size);
        let entry_span = entry_size
            .checked_add(pad)
            .ok_or_else(|| ArchiveError::Corrupt("tar 条目大小溢出".into()))?;
        let raw_display = String::from_utf8_lossy(&raw_bytes).into_owned();
        if matches!(typeflag, b'1' | b'2') {
            return Err(ArchiveError::UnsafeEntryType {
                path: raw_display,
                kind: if typeflag == b'2' {
                    "符号链接"
                } else {
                    "硬链接"
                },
            });
        }
        let raw = std::str::from_utf8(&raw_bytes)
            .map_err(|_| unsafe_path(&raw_display, "tar 条目路径不是合法 UTF-8"))?;
        if typeflag == b'5' {
            validate_dir_path(raw)?;
            if let Err(e) = skip_tar_bytes(&mut decoder, entry_span) {
                check_stream_limit(&decoder, max_stream_bytes, raw)?;
                return Err(e);
            }
            check_stream_limit(&decoder, max_stream_bytes, raw)?;
            continue;
        }
        if typeflag != b'0' && typeflag != 0 {
            return Err(ArchiveError::UnsafeEntryType {
                path: raw.to_string(),
                kind: "非普通文件条目",
            });
        }
        let rel_path = validate_relative_path(raw)?;
        let ExtractTarget::Write(dest_path) = select(&rel_path)? else {
            if let Err(e) = skip_tar_bytes(&mut decoder, entry_span) {
                check_stream_limit(&decoder, max_stream_bytes, raw)?;
                return Err(e);
            }
            check_stream_limit(&decoder, max_stream_bytes, raw)?;
            continue;
        };
        if let Some(limit) = options.max_files
            && summary.files.len() >= limit
        {
            return Err(ArchiveError::TooManyFiles { limit });
        }
        let remaining_total = options
            .max_total_bytes
            .map(|limit| limit.saturating_sub(summary.total_bytes));
        let copy_res = copy_limited_with_sha256(
            (&mut decoder).take(entry_size),
            &dest_path,
            raw,
            options.max_file_bytes,
            remaining_total,
            options.sync_files,
        );
        let (sha256, bytes) = match copy_res {
            Ok(pair) => pair,
            Err(err) => {
                check_stream_limit(&decoder, max_stream_bytes, raw)?;
                return Err(match err {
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
                });
            }
        };
        check_stream_limit(&decoder, max_stream_bytes, raw)?;
        if bytes != entry_size {
            let _ = fs::remove_file(&dest_path);
            return Err(ArchiveError::Corrupt(format!(
                "tar 条目 `{raw}` 数据截断（声明 {entry_size} 字节，实际 {bytes} 字节）"
            )));
        }
        if let Err(e) = skip_tar_bytes(&mut decoder, pad) {
            let _ = fs::remove_file(&dest_path);
            check_stream_limit(&decoder, max_stream_bytes, raw)?;
            return Err(e);
        }
        check_stream_limit(&decoder, max_stream_bytes, raw)?;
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
    let mut gz = GzEncoder::new(Vec::new(), Compression::best());
    for (rel, data, mode) in entries {
        let name = rel.as_bytes();
        if name.len() > 100 {
            let long_len = name.len() + 1;
            write_tar_header(&mut gz, b"././@LongLink", 0o644, long_len as u64, b'L')?;
            write_io(&mut gz, name)?;
            write_io(&mut gz, &[0])?;
            write_tar_padding(&mut gz, long_len)?;
        }
        write_tar_header(&mut gz, name, mode, data.len() as u64, b'0')?;
        write_io(&mut gz, data)?;
        write_tar_padding(&mut gz, data.len())?;
    }
    write_io(&mut gz, &[0u8; TAR_BLOCK * 2])?;
    gz.finish().map_err(|e| ArchiveError::Io(e.to_string()))
}

pub fn extract_tar_gz_to_dir<R: Read>(
    reader: R,
    dest_dir: &Path,
    options: &ExtractOptions,
) -> Result<ExtractSummary, ArchiveError> {
    fs::create_dir_all(dest_dir).map_err(|e| io_path(dest_dir, e))?;
    extract_tar_gz_with(reader, options, |rel| {
        Ok(ExtractTarget::Write(dest_dir.join(rel)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gzip_bytes(raw: &[u8]) -> Vec<u8> {
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        gz.write_all(raw).expect("gz write");
        gz.finish().expect("gz finish")
    }

    #[test]
    fn f5_tar_gz_rejects_skip_entry_decompression_bomb() {
        // 4 MiB of zeros in a skipped entry compresses to a few KiB, bypassing max_total_bytes
        // unless GzDecoder itself is wrapped in a stream cap.
        let big = vec![0u8; 4 * 1024 * 1024];
        let gz = pack_tar_gz_deterministic([
            ("skip.bin", big.as_slice(), 0o644),
            ("ok.txt", b"hi", 0o644),
        ])
        .expect("pack");
        let dir = std::env::temp_dir().join(format!("zenpie-f5-skip-{}", crate::unique_stamp()));
        fs::create_dir_all(&dir).expect("mkdir");
        let opts = ExtractOptions {
            max_files: Some(4),
            max_file_bytes: Some(1024),
            max_total_bytes: Some(1024),
            sync_files: false,
        };
        let res = extract_tar_gz_with(gz.as_slice(), &opts, |rel| {
            if rel == Path::new("ok.txt") {
                Ok(ExtractTarget::Write(dir.join(rel)))
            } else {
                Ok(ExtractTarget::Skip)
            }
        });
        let _ = fs::remove_dir_all(&dir);
        assert!(
            matches!(res, Err(ArchiveError::SizeLimitExceeded { .. })),
            "4 MiB skipped entry must hit outer decompressed stream cap, got {res:?}"
        );
    }

    #[test]
    fn f5_tar_gz_rejects_excessive_record_count() {
        let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
        for i in 0..16_500u32 {
            let name = format!("d{i}/");
            write_tar_header(&mut gz, name.as_bytes(), 0o755, 0, b'5').expect("dir hdr");
        }
        write_io(&mut gz, &[0u8; TAR_BLOCK * 2]).expect("eof");
        let bytes = gz.finish().expect("finish");

        let opts = ExtractOptions {
            max_files: Some(10),
            max_file_bytes: Some(32 * 1024 * 1024),
            max_total_bytes: Some(32 * 1024 * 1024),
            sync_files: false,
        };
        let res = extract_tar_gz_with(bytes.as_slice(), &opts, |_| Ok(ExtractTarget::Skip));
        assert!(
            matches!(res, Err(ArchiveError::TooManyFiles { .. })),
            "16,500 directory records must be rejected by record-count cap, got {res:?}"
        );
    }

    #[test]
    fn f5_tar_gz_pax_u64_max_size_returns_corrupt_not_overflow() {
        let pax_body = b"29 size=18446744073709551615\n";
        let mut tar = Vec::new();
        write_tar_header(
            &mut tar,
            b"PaxHeaders/x",
            0o644,
            pax_body.len() as u64,
            b'x',
        )
        .expect("pax hdr");
        tar.extend_from_slice(pax_body);
        write_tar_padding(&mut tar, pax_body.len()).expect("pax pad");
        write_tar_header(&mut tar, b"dir/", 0o755, 0, b'5').expect("dir hdr");
        tar.extend_from_slice(&[0u8; TAR_BLOCK * 2]);
        let gz = gzip_bytes(&tar);

        let res = extract_tar_gz_with(gz.as_slice(), &ExtractOptions::default(), |_| {
            Ok(ExtractTarget::Skip)
        });
        assert!(
            matches!(res, Err(ArchiveError::Corrupt(_))),
            "PAX size=u64::MAX must return ArchiveError::Corrupt without overflow, got {res:?}"
        );
    }

    #[test]
    fn f5_tar_gz_rejects_truncated_entry_aligned_to_512_bytes() {
        let mut tar = Vec::new();
        write_tar_header(&mut tar, b"trunc.bin", 0o644, 512, b'0').expect("hdr");
        tar.extend_from_slice(&[b'x'; 100]); // truncated mid-entry, pad == 0!
        let gz = gzip_bytes(&tar);

        let dir = std::env::temp_dir().join(format!("zenpie-f5-trunc-{}", crate::unique_stamp()));
        fs::create_dir_all(&dir).expect("mkdir");
        let res = extract_tar_gz_to_dir(gz.as_slice(), &dir, &ExtractOptions::default());
        let _ = fs::remove_dir_all(&dir);
        assert!(
            matches!(res, Err(ArchiveError::Corrupt(_))),
            "truncated 512-byte tar entry must return ArchiveError::Corrupt, got {res:?}"
        );
    }

    #[test]
    fn f5_zip_rejects_oversized_central_directory() {
        let path =
            std::env::temp_dir().join(format!("zenpie-f5-bigcd-{}.zip", crate::unique_stamp()));
        let cd_size: u32 = 17 * 1024 * 1024;
        let mut f = File::create(&path).expect("create zip");
        f.set_len(u64::from(cd_size) + 22).expect("sparse len");
        f.seek(SeekFrom::Start(u64::from(cd_size))).expect("seek");
        let mut eocd = [0u8; 22];
        eocd[0..4].copy_from_slice(b"PK\x05\x06");
        eocd[10..12].copy_from_slice(&1u16.to_le_bytes()); // entries = 1
        eocd[12..16].copy_from_slice(&cd_size.to_le_bytes()); // cd size = 17 MiB
        eocd[16..20].copy_from_slice(&0u32.to_le_bytes()); // cd offset = 0
        f.write_all(&eocd).expect("write eocd");
        drop(f);

        let res = extract_zip_with(&path, &ExtractOptions::default(), |_| {
            Ok(ExtractTarget::Skip)
        });
        let _ = fs::remove_file(&path);
        assert!(
            matches!(res, Err(ArchiveError::SizeLimitExceeded { .. })),
            "17 MiB zip central directory must fail with SizeLimitExceeded before allocation, got {res:?}"
        );
    }
}
