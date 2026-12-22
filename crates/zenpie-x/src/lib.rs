#![forbid(unsafe_code)]

pub mod archive;
pub mod autostart;
pub mod crypto;
pub mod daemon;
pub mod dirs;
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

pub use single_flight::SingleFlight;

use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;

static UNIQUE_STAMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn is_valid_allow_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    if host.contains("://") || host.contains('/') || host.contains(':') || host.contains('*') {
        return false;
    }
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    })
}

pub fn default_os_config_dir(home: &Path) -> PathBuf {
    if cfg!(windows) {
        if let Some(a) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            return PathBuf::from(a);
        }
        return home.join("AppData/Roaming");
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map_or_else(|| home.join(".config"), PathBuf::from)
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

pub fn unique_stamp() -> String {
    let pid = std::process::id();
    let ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = UNIQUE_STAMP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{pid}-{ns}-{seq}")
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
        #[cfg(not(windows))]
        if let Some(rest) = raw.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    #[cfg(windows)]
    {
        dunce::simplified(path).to_path_buf()
    }
    #[cfg(not(windows))]
    {
        path.to_path_buf()
    }
}

pub fn percent_encode(input: &str) -> String {
    percent_encode_with_allowed(input, b"")
}

pub fn percent_encode_with_allowed(input: &str, extra_allowed: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~');
        if unreserved || extra_allowed.contains(&b) {
            out.push(char::from(b));
        } else {
            out.push('%');
            out.push(char::from(HEX[(b >> 4) as usize]));
            out.push(char::from(HEX[(b & 0x0f) as usize]));
        }
    }
    out
}

fn clear_readonly_recursive(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() || fs::read_link(path).is_ok() {
        return;
    }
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
        let writable = if meta.is_dir() {
            mode | 0o700
        } else {
            mode | 0o600
        };
        if writable != mode {
            perms.set_mode(writable);
            let _ = fs::set_permissions(path, perms);
        }
    }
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
    let mut attempt = 0u32;
    loop {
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
                attempt += 1;
                clear_readonly_recursive(path);
                std::thread::sleep(Duration::from_millis(20u64 << (attempt - 1)));
            }
            Err(e) => return Err(e),
        }
    }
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

pub fn atomic_copy_verified(
    src: &Path,
    dst: &Path,
    expected_sha256: &str,
    fsync: bool,
    restrict_0600: bool,
) -> io::Result<u64> {
    use std::io::Read as _;

    let meta = fs::symlink_metadata(src)?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "源文件必须是普通文件且不能为符号链接",
        ));
    }

    let dir = dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;

    let mut reader = File::open(src)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".zenpie-tmp-")
        .tempfile_in(dir)?;
    #[cfg(unix)]
    if restrict_0600 {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = restrict_0600;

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
    let actual = hasher.finalize_hex();
    if actual != expected_sha256 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "源文件在预览后已变动（SHA-256 校验不一致）",
        ));
    }
    if fsync {
        tmp.as_file().sync_all()?;
    }
    persist_tempfile(tmp, dst)?;
    if fsync {
        sync_dir(dir)?;
    }
    Ok(total)
}

fn persist_tempfile(tmp: tempfile::NamedTempFile, path: &Path) -> io::Result<()> {
    let mut tmp = Some(tmp);
    let mut attempt = 0u32;
    loop {
        let file = tmp
            .take()
            .ok_or_else(|| io::Error::other("临时文件已被消费"))?;
        match file.persist(path) {
            Ok(_) => return Ok(()),
            Err(e) if cfg!(windows) && attempt < 5 => {
                attempt += 1;
                tmp = Some(e.file);
                std::thread::sleep(std::time::Duration::from_millis(10 << attempt));
            }
            Err(e) => return Err(e.error),
        }
    }
}

fn atomic_write_inner(
    path: &Path,
    bytes: &[u8],
    restrict_0600: bool,
    fsync: bool,
) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(dir)?;

    let mut tmp = tempfile::Builder::new()
        .prefix(".zenpie-tmp-")
        .tempfile_in(dir)?;
    #[cfg(unix)]
    if restrict_0600 {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = restrict_0600;

    tmp.write_all(bytes)?;
    if fsync {
        tmp.as_file().sync_all()?;
    }

    persist_tempfile(tmp, path)?;
    if fsync {
        sync_dir(dir)?;
    }
    Ok(())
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

pub fn load_json_or_quarantine<T: DeserializeOwned + Default>(path: &Path) -> (T, Option<PathBuf>) {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(_) => return (T::default(), None),
    };
    match crate::json::from_slice::<T>(&bytes) {
        Ok(v) => (v, None),
        Err(_) => {
            let quarantined = quarantine_corrupt_file(path);
            (T::default(), quarantined)
        }
    }
}

pub fn quarantine_corrupt_file(path: &Path) -> Option<PathBuf> {
    let file_name = path.file_name()?.to_string_lossy();
    let ts = now_unix_secs();
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    for seq in 0u32..100 {
        let candidate_name = if seq == 0 {
            format!("{file_name}.corrupt.{ts}")
        } else {
            format!("{file_name}.corrupt.{ts}.{seq}")
        };
        let dest = parent.join(candidate_name);
        if !dest.exists() && fs::rename(path, &dest).is_ok() {
            return Some(dest);
        }
    }
    None
}

pub fn load_cache_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = fs::read(path).ok()?;
    match crate::json::from_slice::<T>(&bytes) {
        Ok(v) => Some(v),
        Err(_) => {
            let _ = remove_if_exists(path);
            None
        }
    }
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
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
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
            let path = entry.path();
            let ft = entry.file_type()?;
            if ft.is_dir() && !ft.is_symlink() {
                remove_dir_all_resilient(&path)?;
            } else {
                fs::remove_file(&path)?;
            }
        }
    }
    let after = dir_size_bytes(&dirs.cache);
    Ok(before.saturating_sub(after))
}

pub fn strip_jsonc(input: &str) -> String {
    let src = input.strip_prefix('\u{feff}').unwrap_or(input);
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut no_comments = Vec::with_capacity(len);
    let mut i = 0usize;
    let mut in_string = false;

    while i < len {
        let b = bytes[i];
        if in_string {
            no_comments.push(b);
            i += 1;
            if b == b'\\' && i < len {
                no_comments.push(bytes[i]);
                i += 1;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        if b == b'"' {
            in_string = true;
            no_comments.push(b);
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    no_comments.push(b'\n');
                }
                i += 1;
            }
            if i + 1 < len {
                i += 2;
            } else {
                i = len;
            }
            continue;
        }
        no_comments.push(b);
        i += 1;
    }

    let mut out = Vec::with_capacity(no_comments.len());
    let mut j = 0usize;
    in_string = false;
    while j < no_comments.len() {
        let b = no_comments[j];
        if in_string {
            out.push(b);
            j += 1;
            if b == b'\\' && j < no_comments.len() {
                out.push(no_comments[j]);
                j += 1;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        if b == b'"' {
            in_string = true;
            out.push(b);
            j += 1;
            continue;
        }
        if b == b',' {
            let mut k = j + 1;
            while k < no_comments.len() && no_comments[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < no_comments.len() && matches!(no_comments[k], b'}' | b']') {
                j += 1;
                continue;
            }
        }
        out.push(b);
        j += 1;
    }

    String::from_utf8(out).unwrap_or_default()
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

    #[test]
    fn restricted_write_sets_0600_on_unix() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("secret.json");
        atomic_write_restricted(&path, b"{\"k\":1}").expect("restricted write");
        assert_eq!(fs::read(&path).expect("read"), b"{\"k\":1}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
    }

    #[test]
    fn graded_recovery_quarantines_config_and_silently_drops_cache() {
        let dir = tempfile::tempdir().expect("tempdir");
        let cfg_path = dir.path().join("desktop.json");
        fs::write(&cfg_path, b"{not valid json").expect("write corrupt");
        let (val, quarantined): (serde_json::Value, _) = load_json_or_quarantine(&cfg_path);
        assert_eq!(val, serde_json::Value::Null);
        let backup = quarantined.expect("quarantined path");
        assert!(backup.is_file());
        assert!(!cfg_path.exists());

        let cache_path = dir.path().join("index.json");
        fs::write(&cache_path, b"{corrupt cache").expect("write cache");
        let loaded: Option<serde_json::Value> = load_cache_json(&cache_path);
        assert!(loaded.is_none());
        assert!(!cache_path.exists());
    }

    #[test]
    fn clear_cache_preserves_config_data_and_state() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let d = dirs::Dirs::under(tmp.path());
        d.ensure().expect("ensure");
        atomic_write(&d.config.join("desktop.json"), b"{}").expect("cfg");
        atomic_write(&d.data.join("gateway.json"), b"{}").expect("data");
        atomic_write(
            &d.state.join("discovery-seen.json"),
            b"{\"official\":[\"a\"]}",
        )
        .expect("state");
        atomic_write(&d.cache.join("discovery/official.json"), &[b'x'; 2048]).expect("cache");
        atomic_write(&d.cache.join("packages/abc.zenpie-plugin"), &[b'y'; 4096]).expect("pkg");

        let before = storage_usage(&d);
        assert_eq!(before.cache_bytes, 2048 + 4096);
        let freed = clear_cache(&d).expect("clear");
        assert_eq!(freed, 2048 + 4096);
        assert_eq!(storage_usage(&d).cache_bytes, 0);
        assert!(d.config.join("desktop.json").is_file());
        assert!(d.data.join("gateway.json").is_file());
        assert!(d.state.join("discovery-seen.json").is_file());
    }

    #[test]
    fn atomic_copy_verified_checks_digest_and_supports_binary() {
        let dir = tempfile::tempdir().expect("tempdir");
        let src = dir.path().join("src.bin");
        let dst = dir.path().join("nested/dst.bin");
        let payload = [0u8, 1, 2, 0xff, 0xfe, 42, 0x80];
        fs::write(&src, payload).expect("write src");
        let sha = crypto::sha256_hex(&payload);

        let err = atomic_copy_verified(&src, &dst, &"0".repeat(64), false, false)
            .expect_err("digest mismatch must fail");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(!dst.exists(), "destination must not exist on mismatch");

        let copied = atomic_copy_verified(&src, &dst, &sha, true, false).expect("copy ok");
        assert_eq!(copied, payload.len() as u64);
        assert_eq!(fs::read(&dst).expect("read dst"), payload);
    }

    #[test]
    fn shared_path_encoding_and_resilient_remove_helpers_work() {
        let s1 = unique_stamp();
        let s2 = unique_stamp();
        assert_ne!(s1, s2);
        assert_eq!(
            suffixed(Path::new("zenpie.exe"), ".bak"),
            PathBuf::from("zenpie.exe.bak")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new(r"\\?\C:\Users\Alice\app")),
            PathBuf::from(r"C:\Users\Alice\app")
        );
        assert_eq!(
            strip_verbatim_prefix(Path::new("//?/C:/Users/Alice/app")),
            PathBuf::from("C:/Users/Alice/app")
        );
        assert_eq!(percent_encode("a b/c:d"), "a%20b%2Fc%3Ad");
        assert_eq!(
            percent_encode_with_allowed("http://[::1]:3626/a b", b":/[]"),
            "http://[::1]:3626/a%20b"
        );

        let tmp = tempfile::tempdir().expect("tempdir");
        let dir = tmp.path().join("readonly-tree");
        fs::create_dir_all(dir.join("sub")).expect("mkdir");
        let file = dir.join("sub/file.txt");
        fs::write(&file, b"hello").expect("write");
        let mut perms = fs::metadata(&file).expect("meta").permissions();
        perms.set_readonly(true);
        fs::set_permissions(&file, perms).expect("set readonly");
        remove_dir_all_resilient(&dir).expect("remove readonly tree");
        assert!(!dir.exists());
        remove_dir_all_resilient(&dir).expect("missing ok");

        assert!(is_valid_allow_host("api.openai.com"));
        assert!(is_valid_allow_host("localhost"));
        assert!(!is_valid_allow_host("https://api.openai.com"));
        assert!(!is_valid_allow_host("*.openai.com"));
        assert!(!is_valid_allow_host("api.openai.com:443"));
        assert!(!is_valid_allow_host("-bad.example.com"));
        assert!(
            !default_os_config_dir(Path::new("/tmp/home"))
                .as_os_str()
                .is_empty()
        );
    }
}
