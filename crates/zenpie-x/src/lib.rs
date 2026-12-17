//! 三平台系统原语：原子写、标准目录、IPC、进程回收、代理、纯 Rust TLS、安全归档、OTA 与跨设备同步。
//!
//! 已落地：
//!
//! - [`archive`]：纯 Rust 确定性 `.tar.gz` 打包、安全解压与流式限额哈希；
//! - [`atomic_write`]：原子写（docs/architecture/09-persistence-and-caching.md 的「五条规则」一节）；
//! - [`autostart`]：三平台用户级开机自启（LaunchAgent / systemd --user / HKCU Run）；
//! - [`crypto`]：基于 `graviola` + `subtle` 的统一纯 Rust 密码学原语（SHA-256、HMAC、HKDF、AES-256-GCM、`enc:v1:` 主密钥、CSPRNG）；
//! - [`dirs`]：三平台标准目录与 `ZENPIE_HOME` 隔离（根模块另提供 [`default_os_config_dir`] 与 [`is_valid_allow_host`]）；
//! - [`ipc`]：本机 IPC 与单实例（Unix 域套接字 / Windows 命名管道）；
//! - [`logging`]：按日轮转持久化诊断日志与设置页日志列表/尾部读取；
//! - [`process`]：跨平台子进程辅助（Windows `CREATE_NO_WINDOW` 静默拉起）；
//! - [`protocol`]：全工作区统一的推理协议规范 ID 归一化与 `supported_apis` 映射；
//! - [`proxy`]：统一单机代理配置（`config/network.toml`）、跨平台系统代理探测与连通性测试；
//! - [`shell_wrapper`]：三平台 Shell 配置文件发现、SHA-256 受管区块编辑、固定模板与无递归二进制查找；
//! - [`single_flight`]：基于 `tokio::sync::watch` 的同键并发请求去重器；
//! - [`tls`]：纯 Rust `rustls-graviola` 客户端 TLS 配置原语。

#![forbid(unsafe_code)]

pub mod archive;
pub mod autostart;
pub mod crypto;
pub mod dirs;
pub mod ipc;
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

/// 同进程内单调序号，避免 Windows 系统时钟粒度较粗时同纳秒构造出重复临时文件名。
static UNIQUE_STAMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 校验单个插件 `http_allow_hosts` 域名条目：纯主机名（不含协议、路径、端口与通配符，符合 DNS 标签规范）。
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

/// 平台 CLI 配置目录：Windows `%APPDATA%`（回退 `<home>/AppData/Roaming`）；其余平台 `$XDG_CONFIG_HOME` 或 `<home>/.config`。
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

/// 当前 Unix 时间戳（秒）。
pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// 当前 Unix 时间戳（毫秒）。
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// 生成进程内单调唯一的临时后缀戳（`<pid>-<unix_ns>-<seq>`）。
pub fn unique_stamp() -> String {
    let pid = std::process::id();
    let ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = UNIQUE_STAMP_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{pid}-{ns}-{seq}")
}

/// 在不破坏原始扩展名与编码的前提下为路径追加字符串后缀。
pub fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// 去除 Windows 扩展长度原样前缀（`\\?\`、`\\?\UNC\` 与 `//?/`）。
///
/// Windows 上优先委托 [`dunce::simplified`] 保留超长/保留设备名等必须使用原样前缀的合法路径；
/// 非 Windows 上按词法剥离，便于跨平台同步路径测试与规范化。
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

/// RFC 3986 百分号编码（仅原样保留 `A-Za-z0-9-._~`）。
pub fn percent_encode(input: &str) -> String {
    percent_encode_with_allowed(input, b"")
}

/// RFC 3986 百分号编码（保留非保留字符与 `extra_allowed` 中指定的 ASCII 字节）。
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

/// 跨平台清理目录：删除前递归清除只读属性（不跟随符号链接），Windows 遇到短暂文件占用时按指数退避重试。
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

/// 原子写入文件：同目录临时文件 → 写入 → `fsync` → `rename` 覆盖 → 目录 `fsync`（Unix）。
///
/// 读者要么看到旧内容，要么看到完整的新内容，不会看到写了一半的文件；
/// 进程在任何一步被杀，原文件都保持不变。
///
/// - macOS：`rename` 换上的是新 inode，不会原地覆写已映射文件（docs/architecture/09-persistence-and-caching.md 的「五条规则」一节）。
/// - Windows：`tempfile` 的 `persist` 用 `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`，
///   目标被其他进程短暂占用时会失败，这里按退避重试几次。
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_inner(path, bytes, false, true)
}

/// 原子写入敏感文件：Unix 上在 `rename` 之前收紧临时文件权限为 `0600`（docs/architecture/09-persistence-and-caching.md 的「五条规则」一节）。
pub fn atomic_write_restricted(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_inner(path, bytes, true, true)
}

/// 批量负载原子写入：同目录临时文件 → 写入 → `rename` 覆盖，跳过逐文件 `fsync`（调用方在整批落盘后统一 [`sync_dir`] 与写提交清单）。
pub fn atomic_write_nosync(path: &Path, bytes: &[u8]) -> io::Result<()> {
    atomic_write_inner(path, bytes, false, false)
}

/// 流式校验原子复制：从真实常规文件 `src` 分块读取、边写临时文件边计算 SHA-256，
/// 在 `rename` 覆盖 `dst` 之前强校验摘要等于 `expected_sha256`（不一致则丢弃临时文件，绝不触碰目标）。
/// 返回复制字节数。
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

/// 目录 `fsync`：让 `rename` 本身持久化。Windows 不支持打开目录做 `fsync`，直接跳过。
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    if cfg!(unix) {
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// 删除文件；文件不存在视为成功。
pub fn remove_if_exists(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// 分级自愈读取（`config/` 与 `state/` 偏好和运行态，见 docs/architecture/09-persistence-and-caching.md）：
/// - 文件不存在：返回 `(T::default(), None)`；
/// - 文件损坏或 JSON 解析失败：将坏文件原子重命名为 `<name>.corrupt.<unix_ts>` 留证，返回 `(T::default(), Some(corrupt_path))`。
pub fn load_json_or_quarantine<T: DeserializeOwned + Default>(path: &Path) -> (T, Option<PathBuf>) {
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(_) => return (T::default(), None),
    };
    match serde_json::from_slice::<T>(&bytes) {
        Ok(v) => (v, None),
        Err(_) => {
            let quarantined = quarantine_corrupt_file(path);
            (T::default(), quarantined)
        }
    }
}

/// 将损坏文件重命名为 `<name>.corrupt.<unix_ts>`（已存在时追加序号避免覆盖）。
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

/// 分级自愈读取（`cache/` 可丢弃缓存，见 docs/architecture/09-persistence-and-caching.md）：
/// - 解析失败时静默删除损坏缓存文件并返回 `None`，由调用方按需重建。
pub fn load_cache_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = fs::read(path).ok()?;
    match serde_json::from_slice::<T>(&bytes) {
        Ok(v) => Some(v),
        Err(_) => {
            let _ = remove_if_exists(path);
            None
        }
    }
}

/// `~/.zenpie/` 各分类目录占用统计（docs/architecture/09-persistence-and-caching.md 的「目录分工」一节）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StorageUsage {
    /// 根目录路径（`~/.zenpie` 或 `ZENPIE_HOME`）。
    pub home_dir: PathBuf,
    /// 真源体积（`config/` + `data/`）。
    pub source_bytes: u64,
    /// 可重建缓存体积（`cache/`）。
    pub cache_bytes: u64,
    /// 可轮转日志体积（`logs/`）。
    pub logs_bytes: u64,
    /// 可恢复运行态体积（`state/`）。
    pub state_bytes: u64,
}

/// 递归计算目录字节大小（不跟随符号链接）。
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

/// 统计当前实例各分类目录占用空间。
pub fn storage_usage(dirs: &dirs::Dirs) -> StorageUsage {
    StorageUsage {
        home_dir: dirs.root_dir(),
        source_bytes: dir_size_bytes(&dirs.config).saturating_add(dir_size_bytes(&dirs.data)),
        cache_bytes: dir_size_bytes(&dirs.cache),
        logs_bytes: dir_size_bytes(&dirs.logs),
        state_bytes: dir_size_bytes(&dirs.state),
    }
}

/// 一键清理缓存（docs/architecture/09-persistence-and-caching.md 的「目录分工」一节）：
/// **仅**清空 `cache/` 下可重建文件，严格保留 `config/`、`data/` 与 `state/`（含 `discovery-seen.json`）。
/// 返回释放的字节数。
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

        // 不留临时文件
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
        // Missing path is a no-op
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
