//! `.zenpie-plugin` 打包与安全解包（03-plugin-abi.md §6.1，05 规范 §5.1）。
//!
//! - **格式**：标准 `.tar.gz`（纯 Rust `tar` + `flate2` `rust_backend`），条目位于归档根目录；
//! - **确定性**：条目按路径字节序排序，mtime / uid / gid 归零，权限统一为 `0644`（可执行库 `0755`），
//!   同一份插件目录在任何机器上打出的包 SHA-256 相同；`data/` 运行期目录永不打包；
//! - **解包守门**：拒绝 `..`、绝对路径、盘符、反斜杠与任何链接 / 设备条目；按**实际写入字节数**计数，
//!   文件数 `<= 512`、总量 `<= 64 MiB`（防压缩炸弹）；解包后 Stage 0 解析 `plugin.toml`。

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::{HostPolicy, Manifest};

/// 包扩展名。
pub const EXTENSION: &str = "zenpie-plugin";
/// 单包最多文件数。
pub const MAX_FILES: usize = 512;
/// 单包解压后总字节上限。
pub const MAX_UNPACKED_BYTES: u64 = 64 << 20;
/// 下载的归档本身的上限。
pub const MAX_ARCHIVE_BYTES: u64 = 64 << 20;

/// 打包 / 解包失败。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum PackageError {
    /// IO。
    #[error("IO 失败：{0}")]
    Io(String),
    /// 清单非法。
    #[error("plugin.toml 不合法：{0}")]
    Manifest(String),
    /// 条目路径不安全。
    #[error("归档条目 `{0}` 不安全（路径穿越、绝对路径、盘符或链接）")]
    UnsafeEntry(String),
    /// 超过限额。
    #[error("归档超过限额：{0}")]
    TooLarge(String),
    /// 缺少必需文件。
    #[error("归档缺少 {0}")]
    Missing(String),
}

fn io(e: impl std::fmt::Display) -> PackageError {
    PackageError::Io(e.to_string())
}

/// 纳入打包的文件：`plugin.toml`、清单登记的产物、`icon.svg`、`assets/**`、`lib/**`、`README.md`、`LICENSE`。
fn collect(dir: &Path) -> Result<BTreeMap<String, PathBuf>, PackageError> {
    let mut files = BTreeMap::new();
    for name in [
        "plugin.toml",
        "plugin.wasm",
        "icon.svg",
        "README.md",
        "LICENSE",
    ] {
        let p = dir.join(name);
        if p.is_file() {
            files.insert(name.to_string(), p);
        }
    }
    for sub in ["assets", "lib"] {
        let root = dir.join(sub);
        if root.is_dir() {
            walk(&root, sub, &mut files)?;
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

/// 把插件目录打成确定性 `.zenpie-plugin`，返回归档字节与其 SHA-256。
pub fn pack(dir: &Path) -> Result<(Vec<u8>, String), PackageError> {
    let manifest_text = std::fs::read_to_string(dir.join("plugin.toml"))
        .map_err(|_| PackageError::Missing("plugin.toml".into()))?;
    let manifest =
        Manifest::parse(&manifest_text).map_err(|e| PackageError::Manifest(e.to_string()))?;
    manifest
        .validate(&HostPolicy::default())
        .map_err(|e| PackageError::Manifest(e.to_string()))?;
    let files = collect(dir)?;
    for entry in manifest.entry_files() {
        if !files.contains_key(entry) {
            return Err(PackageError::Missing(entry.to_string()));
        }
    }
    if files.len() > MAX_FILES {
        return Err(PackageError::TooLarge(format!("{} 个文件", files.len())));
    }
    // flate2 的 GzEncoder 默认头部不含时间戳与文件名，输出只取决于输入。
    let gz = GzEncoder::new(Vec::new(), Compression::best());
    let mut tar = tar::Builder::new(gz);
    tar.mode(tar::HeaderMode::Deterministic);
    for (rel, path) in &files {
        let data = std::fs::read(path).map_err(io)?;
        let mut header = tar::Header::new_gnu();
        header.set_size(data.len() as u64);
        header.set_mode(if rel.starts_with("lib/") {
            0o755
        } else {
            0o644
        });
        header.set_mtime(0);
        header.set_uid(0);
        header.set_gid(0);
        header.set_entry_type(tar::EntryType::Regular);
        header.set_cksum();
        tar.append_data(&mut header, rel, data.as_slice())
            .map_err(io)?;
    }
    let bytes = tar.into_inner().map_err(io)?.finish().map_err(io)?;
    let sha = sha256_hex(&bytes);
    Ok((bytes, sha))
}

/// 小写十六进制 SHA-256。
pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn safe_rel(path: &Path) -> Option<PathBuf> {
    let text = path.to_string_lossy();
    if text.contains('\\') || text.contains(':') || text.is_empty() {
        return None;
    }
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => return None,
        }
    }
    (!out.as_os_str().is_empty()).then_some(out)
}

/// 解包结果。
#[derive(Debug, Clone)]
pub struct Unpacked {
    /// 解包目录。
    pub dir: PathBuf,
    /// Stage 0 解析的清单。
    pub manifest: Manifest,
    /// 写入的文件数。
    pub files: usize,
    /// 实际写入字节数。
    pub bytes: u64,
}

/// 安全解包到 `dest`（必须不存在或为空），并做 Stage 0 清单校验。
pub fn unpack(archive: &[u8], dest: &Path, policy: &HostPolicy) -> Result<Unpacked, PackageError> {
    if archive.len() as u64 > MAX_ARCHIVE_BYTES {
        return Err(PackageError::TooLarge(format!(
            "归档 {} 字节",
            archive.len()
        )));
    }
    std::fs::create_dir_all(dest).map_err(io)?;
    let mut tar = tar::Archive::new(GzDecoder::new(archive));
    let mut files = 0usize;
    let mut total = 0u64;
    for entry in tar.entries().map_err(io)? {
        let mut entry = entry.map_err(io)?;
        let raw = entry.path().map_err(io)?.into_owned();
        let shown = raw.to_string_lossy().into_owned();
        let ty = entry.header().entry_type();
        if ty.is_dir() {
            safe_rel(&raw).ok_or_else(|| PackageError::UnsafeEntry(shown.clone()))?;
            continue;
        }
        if !ty.is_file() {
            return Err(PackageError::UnsafeEntry(shown));
        }
        let rel = safe_rel(&raw).ok_or_else(|| PackageError::UnsafeEntry(shown.clone()))?;
        if rel.starts_with("data") {
            return Err(PackageError::UnsafeEntry(shown));
        }
        files += 1;
        if files > MAX_FILES {
            return Err(PackageError::TooLarge(format!("超过 {MAX_FILES} 个文件")));
        }
        let target = dest.join(&rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(io)?;
        }
        let mut out = std::fs::File::create(&target).map_err(io)?;
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = entry.read(&mut buf).map_err(io)?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > MAX_UNPACKED_BYTES {
                return Err(PackageError::TooLarge(format!(
                    "解压后超过 {} MiB",
                    MAX_UNPACKED_BYTES >> 20
                )));
            }
            out.write_all(&buf[..n]).map_err(io)?;
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"
schema_version = 1
id = "pkg-demo"
name = "Pkg Demo"
version = "0.1.0"
abi_version = "0.1"
kind = "wasm"
activation = "lazy"
repository = "https://github.com/example/pkg-demo"
description = "package fixture"

[[modules]]
slot = "observer"
name = "default"
cardinality = "multi"
"#;

    fn plugin_dir() -> tempfile::TempDir {
        let d = tempfile::tempdir().expect("tempdir");
        std::fs::write(d.path().join("plugin.toml"), MANIFEST).expect("manifest");
        std::fs::write(d.path().join("plugin.wasm"), b"\0asm\x01\0\0\0").expect("wasm");
        std::fs::create_dir_all(d.path().join("assets/rules")).expect("assets");
        std::fs::write(d.path().join("assets/rules/a.md"), "rule").expect("asset");
        std::fs::create_dir_all(d.path().join("data")).expect("data");
        std::fs::write(d.path().join("data/state.json"), "{}").expect("data");
        d
    }

    #[test]
    fn pack_is_deterministic_and_roundtrips() {
        let a = plugin_dir();
        let (bytes1, sha1) = pack(a.path()).expect("pack");
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(a.path().join("data/state.json"), "{\"changed\":1}").expect("data");
        let (bytes2, sha2) = pack(a.path()).expect("pack again");
        assert_eq!(sha1, sha2, "data/ 变化与时间不影响包哈希");
        assert_eq!(bytes1, bytes2);
        let out = tempfile::tempdir().expect("out");
        let u = unpack(&bytes1, &out.path().join("pkg"), &HostPolicy::default()).expect("unpack");
        assert_eq!(u.manifest.id, "pkg-demo");
        assert_eq!(u.files, 3);
        assert!(!out.path().join("pkg/data").exists(), "data/ 永不打包");
        assert_eq!(
            std::fs::read_to_string(out.path().join("pkg/assets/rules/a.md")).expect("asset"),
            "rule"
        );
    }

    fn raw_tar(entries: &[(&str, &[u8], tar::EntryType)]) -> Vec<u8> {
        let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        for (path, data, ty) in entries {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(*ty);
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            // 绕过 Builder 的路径检查，模拟恶意归档
            let name = h.as_old_mut().name.as_mut();
            name[..path.len()].copy_from_slice(path.as_bytes());
            h.set_cksum();
            tar.append(&h, *data).expect("append");
        }
        tar.into_inner().expect("tar").finish().expect("gz")
    }

    #[test]
    fn rejects_traversal_links_and_bombs() {
        let out = tempfile::tempdir().expect("out");
        let p = HostPolicy::default();
        for (name, ty) in [
            ("../evil", tar::EntryType::Regular),
            ("/abs", tar::EntryType::Regular),
            ("a\\b", tar::EntryType::Regular),
            ("c:x", tar::EntryType::Regular),
            ("link", tar::EntryType::Symlink),
            ("hard", tar::EntryType::Link),
            ("data/x", tar::EntryType::Regular),
        ] {
            let bytes = raw_tar(&[(name, b"x", ty)]);
            let err = unpack(
                &bytes,
                &out.path().join(name.replace(['/', '\\', ':', '.'], "_")),
                &p,
            )
            .expect_err(name);
            assert!(matches!(err, PackageError::UnsafeEntry(_)), "{name}: {err}");
        }
        // 压缩炸弹：声明小、实际大
        let big = vec![0u8; (MAX_UNPACKED_BYTES + 1) as usize];
        let bytes = raw_tar(&[("plugin.wasm", &big, tar::EntryType::Regular)]);
        assert!(bytes.len() < 1 << 20, "高压缩比");
        assert!(matches!(
            unpack(&bytes, &out.path().join("bomb"), &p),
            Err(PackageError::TooLarge(_))
        ));
        // 缺清单
        let bytes = raw_tar(&[("plugin.wasm", b"x", tar::EntryType::Regular)]);
        assert!(matches!(
            unpack(&bytes, &out.path().join("nomanifest"), &p),
            Err(PackageError::Missing(_))
        ));
    }
}
