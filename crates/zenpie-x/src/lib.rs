pub mod archive;
pub mod autostart;
pub mod base64;
pub mod crypto;
pub mod daemon;
pub mod dirs;
pub mod http;
pub mod icon;
pub mod ipc;
pub mod json;
pub mod local_time;
pub mod logging;
pub mod ota;
pub mod process;
pub mod protocol;
pub mod proxy;
pub mod shell_wrapper;
pub mod single_flight;
pub mod sync;
pub mod tls;
pub mod tmp;
pub mod toml_codec;
pub mod url;
#[cfg(windows)]
pub mod win_reg;
pub mod ws_rpc;

pub use single_flight::SingleFlight;

use std::fs::{self, File};
use std::io::{self, Read as _, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use deser::{Deserialize, Serialize};

static UNIQUE_STAMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn is_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(crate) fn read_json_opt<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    json::from_slice(&fs::read(path).ok()?).ok()
}

pub(crate) fn write_json_pretty<T: Serialize>(path: &Path, val: &T, sync: bool) -> io::Result<()> {
    let bytes =
        json::to_vec_pretty(val).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    atomic_write_inner(path, &bytes, false, sync)
}

pub fn is_valid_allow_host(host: &str) -> bool {
    if host.is_empty()
        || host.len() > 253
        || host.contains("://")
        || host.contains('/')
        || host.contains(':')
        || host.contains('*')
    {
        return false;
    }
    host.split('.').all(|l| {
        !l.is_empty()
            && l.len() <= 63
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !l.starts_with('-')
            && !l.ends_with('-')
    })
}

pub fn default_os_config_dir(home: &Path) -> PathBuf {
    let (var, fallback) = if cfg!(windows) {
        ("APPDATA", "AppData/Roaming")
    } else {
        ("XDG_CONFIG_HOME", ".config")
    };
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map_or_else(|| home.join(fallback), PathBuf::from)
}

fn unix_duration() -> Duration {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}

pub fn now_unix_secs() -> u64 {
    unix_duration().as_secs()
}

pub fn now_unix_ms() -> u64 {
    u64::try_from(unix_duration().as_millis()).unwrap_or(u64::MAX)
}

pub fn unique_stamp() -> String {
    format!(
        "{}-{}-{}",
        std::process::id(),
        unix_duration().as_nanos(),
        UNIQUE_STAMP_SEQ.fetch_add(1, Ordering::Relaxed)
    )
}

pub fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    if let Some(raw) = path.to_str() {
        if let Some(rest) = raw
            .strip_prefix(r"\\?\UNC\")
            .or_else(|| raw.strip_prefix(r"\\?\unc\"))
        {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = raw.strip_prefix("//?/") {
            return PathBuf::from(rest);
        }
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            #[cfg(not(windows))]
            return PathBuf::from(rest);
            #[cfg(windows)]
            {
                let b = rest.as_bytes();
                if b.len() >= 2
                    && b[0].is_ascii_alphabetic()
                    && b[1] == b':'
                    && (b.len() == 2 || b[2] == b'\\')
                {
                    return PathBuf::from(rest);
                }
            }
        }
    }
    path.to_path_buf()
}

pub fn canonicalize_clean(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path).map(|p| strip_verbatim_prefix(&p))
}

pub fn normalize_windows_path(path: &Path) -> String {
    let clean = strip_verbatim_prefix(path);
    let raw = clean.to_string_lossy().replace('/', "\\");
    let is_unc = raw.starts_with(r"\\");

    let (prefix, rest) = if is_unc {
        (r"\\".to_string(), raw.trim_start_matches('\\'))
    } else if raw.len() >= 2 && raw.as_bytes()[1] == b':' && raw.as_bytes()[0].is_ascii_alphabetic()
    {
        let drive = raw[..2].to_ascii_lowercase();
        let after = raw[2..].trim_start_matches('\\');
        (format!(r"{drive}\"), after)
    } else if raw.starts_with('\\') {
        (r"\".to_string(), raw.trim_start_matches('\\'))
    } else {
        (String::new(), raw.as_str())
    };

    let mut stack: Vec<String> = Vec::new();
    for seg in rest.split('\\') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            if let Some(last) = stack.last()
                && last != ".."
            {
                stack.pop();
            } else if prefix.is_empty() {
                stack.push("..".to_string());
            }
            continue;
        }
        stack.push(seg.to_lowercase());
    }

    let joined = stack.join("\\");
    if prefix.is_empty() {
        joined
    } else if joined.is_empty() {
        prefix
    } else {
        format!("{prefix}{joined}")
    }
}

pub fn percent_encode(input: &str) -> String {
    percent_encode_with_allowed(input, b"")
}

pub fn percent_encode_with_allowed(input: &str, extra_allowed: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'.' | b'_' | b'~')
            || extra_allowed.contains(&b)
        {
            out.push(char::from(b));
        } else {
            out.extend([
                '%',
                char::from(HEX[(b >> 4) as usize]),
                char::from(HEX[(b & 0x0f) as usize]),
            ]);
        }
    }
    out
}

pub(crate) fn clear_readonly_single(path: &Path, meta: &fs::Metadata) {
    #[cfg(windows)]
    {
        let mut perms = meta.permissions();
        if perms.readonly() {
            #[expect(
                clippy::permissions_set_readonly_false,
                reason = "Windows-only FILE_ATTRIBUTE_READONLY clear; Unix uses PermissionsExt below"
            )]
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = meta.permissions();
        let mode = perms.mode();
        let writable = mode | if meta.is_dir() { 0o700 } else { 0o600 };
        if writable != mode {
            perms.set_mode(writable);
            let _ = fs::set_permissions(path, perms);
        }
    }
}

fn clear_readonly_recursive(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() || fs::read_link(path).is_ok() {
        return;
    }
    clear_readonly_single(path, &meta);
    if meta.is_dir() {
        for entry in fs::read_dir(path).into_iter().flatten().flatten() {
            clear_readonly_recursive(&entry.path());
        }
    }
}

pub fn remove_dir_all_resilient(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path).is_err() {
        return Ok(());
    }
    clear_readonly_recursive(path);
    for attempt in 0u32..=5 {
        match fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) if attempt < 5 => {
                let retryable = matches!(
                    e.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::DirectoryNotEmpty
                ) || matches!(e.raw_os_error(), Some(5 | 32 | 145));
                if !retryable {
                    return Err(e);
                }
                clear_readonly_recursive(path);
                std::thread::sleep(Duration::from_millis(20u64 << attempt));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_inner(path, bytes, false, true)
}

pub fn atomic_write_restricted(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_inner(path, bytes, true, true)
}

pub fn atomic_write_nosync(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_inner(path, bytes, false, false)
}

fn with_atomic_temp<T>(
    path: &Path,
    restrict_0600: bool,
    fsync: bool,
    write_fn: impl FnOnce(&mut tmp::TempFile) -> io::Result<T>,
) -> io::Result<T> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;
    let mut tmp = tmp::TempFile::create_in(dir, ".zenpie-tmp-")?;
    #[cfg(unix)]
    if restrict_0600 {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = restrict_0600;
    let out = write_fn(&mut tmp)?;
    if fsync {
        tmp.as_file().sync_all()?;
    }
    tmp.persist(path)?;
    if fsync {
        sync_dir(dir)?;
    }
    Ok(out)
}

pub fn atomic_copy_verified(
    src: &Path,
    dst: &Path,
    expected_sha256: &str,
    fsync: bool,
    restrict_0600: bool,
) -> io::Result<u64> {
    let meta = fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "源文件必须是普通文件且不能为符号链接",
        ));
    }
    let mut reader = File::open(src)?;
    with_atomic_temp(dst, restrict_0600, fsync, |tmp| {
        let mut hasher = crypto::Sha256Hasher::new();
        let mut buf = [0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            tmp.write_all(&buf[..n])?;
            total = total.saturating_add(n as u64);
        }
        if hasher.finalize_hex() != expected_sha256 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "源文件在预览后已变动（SHA-256 校验不一致）",
            ));
        }
        Ok(total)
    })
}

fn atomic_write_inner(
    path: &Path,
    bytes: &[u8],
    restrict_0600: bool,
    fsync: bool,
) -> io::Result<()> {
    with_atomic_temp(path, restrict_0600, fsync, |tmp| tmp.write_all(bytes))
}

pub fn sync_dir(dir: &Path) -> io::Result<()> {
    if cfg!(unix) {
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}

pub fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

pub fn remove_file_resilient(path: &Path) -> io::Result<()> {
    for attempt in 0u32..=3 {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) if attempt < 3 => {
                let retryable = e.kind() == io::ErrorKind::PermissionDenied
                    || matches!(e.raw_os_error(), Some(5 | 32));
                if !retryable {
                    return Err(e);
                }
                if let Ok(meta) = fs::symlink_metadata(path)
                    && !meta.file_type().is_symlink()
                {
                    clear_readonly_single(path, &meta);
                }
                std::thread::sleep(Duration::from_millis(20u64 << attempt));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub fn load_json_or_quarantine<T: for<'de> Deserialize<'de> + Default>(
    path: &Path,
) -> (T, Option<PathBuf>) {
    let Ok(bytes) = fs::read(path) else {
        return (T::default(), None);
    };
    match json::from_slice::<T>(&bytes) {
        Ok(v) => (v, None),
        Err(_) => (T::default(), quarantine_corrupt_file(path)),
    }
}

pub fn quarantine_corrupt_file(path: &Path) -> Option<PathBuf> {
    let file_name = path.file_name()?.to_string_lossy();
    let ts = now_unix_secs();
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    for seq in 0u32..100 {
        let name = if seq == 0 {
            format!("{file_name}.corrupt.{ts}")
        } else {
            format!("{file_name}.corrupt.{ts}.{seq}")
        };
        let dest = parent.join(name);
        if !dest.exists() && fs::rename(path, &dest).is_ok() {
            return Some(dest);
        }
    }
    None
}

pub fn load_cache_json<T: for<'de> Deserialize<'de>>(path: &Path) -> Option<T> {
    let bytes = fs::read(path).ok()?;
    json::from_slice::<T>(&bytes).ok().or_else(|| {
        let _ = remove_if_exists(path);
        None
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StorageUsage {
    pub home_dir: PathBuf,
    pub source_bytes: u64,
    pub cache_bytes: u64,
    pub logs_bytes: u64,
    pub state_bytes: u64,
}

pub fn dir_size_bytes(dir: &Path) -> u64 {
    let mut total = 0u64;
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            total = total.saturating_add(dir_size_bytes(&entry.path()));
        } else if let Ok(meta) = entry.metadata() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

pub fn storage_usage(dirs: &dirs::Dirs) -> StorageUsage {
    StorageUsage {
        home_dir: dirs.root_dir(),
        source_bytes: dir_size_bytes(&dirs.config).saturating_add(dir_size_bytes(&dirs.data)),
        cache_bytes: dir_size_bytes(&dirs.cache),
        logs_bytes: dir_size_bytes(&dirs.logs),
        state_bytes: dir_size_bytes(&dirs.state),
    }
}

pub fn clear_cache(dirs: &dirs::Dirs) -> io::Result<u64> {
    let before = dir_size_bytes(&dirs.cache);
    if dirs.cache.exists() {
        for entry in fs::read_dir(&dirs.cache)? {
            let entry = entry?;
            let ft = entry.file_type()?;
            if ft.is_dir() && !ft.is_symlink() {
                remove_dir_all_resilient(&entry.path())?;
            } else {
                fs::remove_file(entry.path())?;
            }
        }
    }
    Ok(before.saturating_sub(dir_size_bytes(&dirs.cache)))
}

fn skip_jsonc_comment(bytes: &[u8], mut i: usize, mut out: Option<&mut Vec<u8>>) -> Option<usize> {
    if bytes[i] != b'/' {
        return None;
    }
    match bytes.get(i + 1) {
        Some(b'/') => {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            Some(i)
        }
        Some(b'*') => {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n'
                    && let Some(buf) = out.as_deref_mut()
                {
                    buf.push(b'\n');
                }
                i += 1;
            }
            Some((i + 2).min(bytes.len()))
        }
        _ => None,
    }
}

fn next_jsonc_byte(bytes: &[u8], mut i: usize) -> Option<u8> {
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
        } else if let Some(next) = skip_jsonc_comment(bytes, i, None) {
            i = next;
        } else {
            return Some(bytes[i]);
        }
    }
    None
}

pub fn strip_jsonc(input: &str) -> String {
    let bytes = input.strip_prefix('\u{feff}').unwrap_or(input).as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let (mut i, mut in_str) = (0usize, false);
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            out.push(b);
            i += 1;
            if b == b'\\' && i < bytes.len() {
                out.push(bytes[i]);
                i += 1;
            } else if b == b'"' {
                in_str = false;
            }
        } else if let Some(next) = skip_jsonc_comment(bytes, i, Some(&mut out)) {
            i = next;
        } else if b == b',' && matches!(next_jsonc_byte(bytes, i + 1), Some(b'}' | b']')) {
            i += 1;
        } else {
            in_str = b == b'"';
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap_or_default()
}
