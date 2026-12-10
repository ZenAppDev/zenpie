//! Stage 0/1：静态扫描与确定性摘要（03-plugin-abi.md §7）。
//!
//! 关键约束：**只读 `plugin.toml`，绝不执行任何插件代码**。
//! 联合 SHA-256 必须与遍历顺序无关，否则同一份插件在不同机器上会得到不同哈希，
//! 信任账本就失效了。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use zenpie_x::crypto::Sha256Hasher;

use crate::{HostPolicy, Manifest, ManifestError, ScanError};

/// 扫描到的一个插件目录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginDir {
    /// 目录绝对路径。
    pub path: PathBuf,
    /// 解析后的清单。
    pub manifest: Manifest,
    /// 目录名与清单 id 是否一致（不一致只告警，不拒绝：安装目录由宿主管理）。
    pub dir_name_matches_id: bool,
}

/// 一次扫描的结果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanReport {
    /// 成功解析的插件。
    pub plugins: Vec<PluginDir>,
    /// 清单语法合法但 ABI / 声明式 UI 版本不兼容的已装插件（绝不进入 `gate`/`Loader`，仅用于以 `Rejected` 展示并触发升级）。
    pub incompatible: Vec<(PluginDir, ScanError)>,
    /// 失败项与原因，不阻断其它插件的加载。
    pub failures: Vec<(PathBuf, ScanError)>,
}

fn is_upgradeable_incompatibility(err: &ManifestError) -> bool {
    matches!(
        err,
        ManifestError::IncompatibleAbiVersion { .. }
            | ManifestError::IncompatibleDeclVersion { .. }
    )
}

fn parse_incompatible_plugin_dir(dir: &Path) -> Option<PluginDir> {
    let text = std::fs::read_to_string(dir.join("plugin.toml")).ok()?;
    let manifest = Manifest::parse(&text).ok()?;
    if !crate::manifest::valid_id(&manifest.id) || manifest.modules.is_empty() {
        return None;
    }
    let dir_name_matches_id = dir
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == manifest.id);
    Some(PluginDir {
        path: dir.to_path_buf(),
        manifest,
        dir_name_matches_id,
    })
}

/// 计算文件集合的联合 SHA-256。
///
/// 规则（§7 Stage 0/1）：按**相对路径的字节序**排序后依次喂入
/// `相对路径长度 + 路径 + 文件长度 + 内容`，保证与文件系统遍历顺序无关。
pub fn combine_sha256(files: &BTreeMap<String, Vec<u8>>) -> String {
    let mut hasher = Sha256Hasher::new();
    for (path, bytes) in files {
        hasher.update((path.len() as u64).to_le_bytes());
        hasher.update(path.as_bytes());
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    }
    hasher.finalize_hex()
}

/// Stage 1：计算插件目录的确定性联合 SHA-256。
///
/// 纳入摘要的文件（§7 Stage 0/1）：`plugin.toml`、清单登记的产物（[`Manifest::entry_files`]）
/// 与 `assets/` 下的全部文件。
///
/// - `data/` 是插件运行期的隔离 KV，内容随使用变化，**必须排除**，否则每次运行后都会触发重新确认。
/// - 相对路径一律用 `/` 拼接，保证 Windows 与 Unix 上同一份插件得到同一个哈希。
/// - 遇到符号链接直接拒绝：它可能指向插件目录之外，让摘要覆盖不到实际加载的内容。
pub fn digest_dir(path: &Path, manifest: &Manifest) -> Result<String, ScanError> {
    let mut files = BTreeMap::new();
    read_regular_file(&path.join("plugin.toml"), "plugin.toml", &mut files)?;
    for entry in manifest.entry_files() {
        read_regular_file(&path.join(entry), entry, &mut files)?;
    }

    let assets = path.join("assets");
    match std::fs::symlink_metadata(&assets) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(ScanError::Symlink {
                path: assets.display().to_string(),
            });
        }
        Ok(meta) if meta.is_dir() => collect_dir(&assets, "assets", &mut files)?,
        Ok(_) => {
            return Err(ScanError::Io {
                path: assets.display().to_string(),
                reason: "assets 必须是目录".to_string(),
            });
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_error(&assets, &e)),
    }
    Ok(combine_sha256(&files))
}

fn io_error(path: &Path, err: &std::io::Error) -> ScanError {
    ScanError::Io {
        path: path.display().to_string(),
        reason: err.to_string(),
    }
}

fn read_regular_file(
    abs: &Path,
    rel: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), ScanError> {
    let meta = std::fs::symlink_metadata(abs).map_err(|e| io_error(abs, &e))?;
    if meta.file_type().is_symlink() {
        return Err(ScanError::Symlink {
            path: abs.display().to_string(),
        });
    }
    if !meta.is_file() {
        return Err(ScanError::Io {
            path: abs.display().to_string(),
            reason: "不是普通文件".to_string(),
        });
    }
    let bytes = std::fs::read(abs).map_err(|e| io_error(abs, &e))?;
    files.insert(rel.to_string(), bytes);
    Ok(())
}

fn collect_dir(
    dir: &Path,
    rel: &str,
    files: &mut BTreeMap<String, Vec<u8>>,
) -> Result<(), ScanError> {
    let entries = std::fs::read_dir(dir).map_err(|e| io_error(dir, &e))?;
    for entry in entries {
        let entry = entry.map_err(|e| io_error(dir, &e))?;
        let abs = entry.path();
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return Err(ScanError::Io {
                path: abs.display().to_string(),
                reason: "文件名不是合法 UTF-8，无法得到跨平台一致的摘要".to_string(),
            });
        };
        let child = format!("{rel}/{name}");
        // file_type() 不跟随符号链接，正好用来识别它。
        let file_type = entry.file_type().map_err(|e| io_error(&abs, &e))?;
        if file_type.is_symlink() {
            return Err(ScanError::Symlink {
                path: abs.display().to_string(),
            });
        } else if file_type.is_dir() {
            collect_dir(&abs, &child, files)?;
        } else {
            read_regular_file(&abs, &child, files)?;
        }
    }
    Ok(())
}

/// 扫描一个插件目录：解析清单、校验合法性、检查产物存在性。
///
/// 返回 `(清单, 联合哈希输入)`，哈希输入由调用方决定要不要真的算
/// （Stage 0 只扫元数据，Stage 1 才读产物）。
pub fn scan_dir(path: &Path, policy: &HostPolicy) -> Result<(PluginDir, Manifest), ScanError> {
    if !path.is_dir() {
        return Err(ScanError::MissingDir {
            path: path.display().to_string(),
        });
    }
    let manifest_path = path.join("plugin.toml");
    if !manifest_path.is_file() {
        return Err(ScanError::MissingManifest {
            path: path.display().to_string(),
        });
    }
    let text = std::fs::read_to_string(&manifest_path).map_err(|e| ScanError::Io {
        path: manifest_path.display().to_string(),
        reason: e.to_string(),
    })?;

    let manifest = Manifest::parse(&text).map_err(|source| ScanError::InvalidManifest {
        path: manifest_path.display().to_string(),
        source,
    })?;
    manifest
        .validate(policy)
        .map_err(|source| ScanError::InvalidManifest {
            path: manifest_path.display().to_string(),
            source,
        })?;

    for entry in manifest.entry_files() {
        if !path.join(entry).exists() {
            return Err(ScanError::MissingEntry {
                path: path.display().to_string(),
                entry: entry.to_string(),
            });
        }
    }

    let dir_name_matches_id = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n == manifest.id);

    Ok((
        PluginDir {
            path: path.to_path_buf(),
            manifest: manifest.clone(),
            dir_name_matches_id,
        },
        manifest,
    ))
}

/// 扫描整个插件根目录，单个插件失败不影响其它插件。
pub fn scan_root(root: &Path, policy: &HostPolicy) -> ScanReport {
    let mut report = ScanReport::default();
    let Ok(entries) = std::fs::read_dir(root) else {
        report.failures.push((
            root.to_path_buf(),
            ScanError::MissingDir {
                path: root.display().to_string(),
            },
        ));
        return report;
    };
    // 排序保证报告稳定，便于快照测试与人工核对。
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        // 以 `.` 开头的目录是宿主自己的（`.rollback/` 回退快照、`.staging/` 暂存），不是插件
        .filter(|p| {
            p.is_dir()
                && !p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with('.'))
        })
        .collect();
    dirs.sort();

    for dir in dirs {
        match scan_dir(&dir, policy) {
            Ok((plugin, _)) => report.plugins.push(plugin),
            Err(err) => {
                if let ScanError::InvalidManifest { ref source, .. } = err
                    && is_upgradeable_incompatibility(source)
                    && let Some(plugin) = parse_incompatible_plugin_dir(&dir)
                {
                    report.incompatible.push((plugin, err.clone()));
                }
                report.failures.push((dir, err));
            }
        }
    }
    report
}

// ------------------------------------------------------------------ L1 扫描快检索引（11 规范 §4.2）

/// 受摘要覆盖的单个文件的元信息指纹。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStat {
    /// 相对插件目录的路径（统一 `/` 分隔）。
    pub rel_path: String,
    /// 文件字节大小。
    pub size: u64,
    /// 修改时间（Unix 秒）。
    pub mtime_secs: u64,
    /// 修改时间纳秒分量。
    pub mtime_nanos: u32,
    /// 状态变更时间（Unix 秒，Unix 下用于捕捉同大小/回拨 mtime 篡改）。
    #[serde(default)]
    pub ctime_secs: i64,
    /// 状态变更时间纳秒分量。
    #[serde(default)]
    pub ctime_nanos: i64,
    /// inode 编号（Unix 下用于捕捉替换文件）。
    #[serde(default)]
    pub ino: u64,
}

/// 单个插件目录的扫描快检缓存项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanIndexEntry {
    /// 插件目录名。
    pub dir_name: String,
    /// 按相对路径排序的受哈希文件元信息列表。
    pub files: Vec<FileStat>,
    /// 上次全量计算得到的联合 SHA-256。
    pub combined_sha256: String,
}

/// 本地已装插件扫描快检缓存（`cache/scan-index.json`，11-persistence-and-caching.md §4.2）。
///
/// 仅用于加速常规扫描：任一文件增删或 `(size, mtime, ctime, ino)` 变化立即全量重算；
/// Stage 2 首次确认、权限审批与激活校验时通过 `force_full_verify = true` 强制做真字节复核。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanIndex {
    /// 格式版本。
    #[serde(default = "scan_index_schema")]
    pub schema_version: u32,
    /// `plugin_id -> 快检项`。
    #[serde(default)]
    pub entries: BTreeMap<String, ScanIndexEntry>,
}

fn scan_index_schema() -> u32 {
    1
}

impl Default for ScanIndex {
    fn default() -> Self {
        Self {
            schema_version: 1,
            entries: BTreeMap::new(),
        }
    }
}

impl ScanIndex {
    /// 从 `cache/scan-index.json` 读取；不存在或损坏时静默删除并返回空索引（§6.2）。
    pub fn load(path: &Path) -> Self {
        zenpie_x::load_cache_json::<Self>(path)
            .filter(|idx| idx.schema_version == 1)
            .unwrap_or_default()
    }

    /// 原子落盘至 `cache/scan-index.json`。
    pub fn save(&self, path: &Path) -> Result<(), ScanError> {
        let bytes = serde_json::to_vec(self).map_err(|e| ScanError::Io {
            path: path.display().to_string(),
            reason: e.to_string(),
        })?;
        zenpie_x::atomic_write(path, &bytes).map_err(|e| io_error(path, &e))
    }

    /// 移除已卸载插件的残留快检项。
    pub fn retain_plugins(&mut self, installed_ids: &BTreeSet<String>) {
        self.entries.retain(|id, _| installed_ids.contains(id));
    }
}

fn stat_regular_file(abs: &Path, rel: &str, out: &mut Vec<FileStat>) -> Result<(), ScanError> {
    let meta = std::fs::symlink_metadata(abs).map_err(|e| io_error(abs, &e))?;
    if meta.file_type().is_symlink() {
        return Err(ScanError::Symlink {
            path: abs.display().to_string(),
        });
    }
    if !meta.is_file() {
        return Err(ScanError::Io {
            path: abs.display().to_string(),
            reason: "不是普通文件".to_string(),
        });
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .unwrap_or_default();
    #[cfg(unix)]
    let (ctime_secs, ctime_nanos, ino) = {
        use std::os::unix::fs::MetadataExt;
        (meta.ctime(), meta.ctime_nsec(), meta.ino())
    };
    #[cfg(not(unix))]
    let (ctime_secs, ctime_nanos, ino) = (0, 0, 0);

    out.push(FileStat {
        rel_path: rel.to_string(),
        size: meta.len(),
        mtime_secs: mtime.as_secs(),
        mtime_nanos: mtime.subsec_nanos(),
        ctime_secs,
        ctime_nanos,
        ino,
    });
    Ok(())
}

fn collect_stats_dir(dir: &Path, rel: &str, out: &mut Vec<FileStat>) -> Result<(), ScanError> {
    let entries = std::fs::read_dir(dir).map_err(|e| io_error(dir, &e))?;
    for entry in entries {
        let entry = entry.map_err(|e| io_error(dir, &e))?;
        let abs = entry.path();
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return Err(ScanError::Io {
                path: abs.display().to_string(),
                reason: "文件名不是合法 UTF-8，无法得到跨平台一致的摘要".to_string(),
            });
        };
        let child = format!("{rel}/{name}");
        let file_type = entry.file_type().map_err(|e| io_error(&abs, &e))?;
        if file_type.is_symlink() {
            return Err(ScanError::Symlink {
                path: abs.display().to_string(),
            });
        } else if file_type.is_dir() {
            collect_stats_dir(&abs, &child, out)?;
        } else {
            stat_regular_file(&abs, &child, out)?;
        }
    }
    Ok(())
}

fn collect_plugin_stats(path: &Path, manifest: &Manifest) -> Result<Vec<FileStat>, ScanError> {
    let mut stats = Vec::new();
    stat_regular_file(&path.join("plugin.toml"), "plugin.toml", &mut stats)?;
    for entry in manifest.entry_files() {
        stat_regular_file(&path.join(entry), entry, &mut stats)?;
    }
    let assets = path.join("assets");
    match std::fs::symlink_metadata(&assets) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(ScanError::Symlink {
                path: assets.display().to_string(),
            });
        }
        Ok(meta) if meta.is_dir() => collect_stats_dir(&assets, "assets", &mut stats)?,
        Ok(_) => {
            return Err(ScanError::Io {
                path: assets.display().to_string(),
                reason: "assets 必须是目录".to_string(),
            });
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_error(&assets, &e)),
    }
    stats.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    Ok(stats)
}

/// 带 L1 快检缓存的联合 SHA-256 计算：
/// - 返回 `(combined_sha256, cache_hit)`；
/// - `force_full_verify = true` 时强制执行真字节 `digest_dir` 并更新缓存条目；
/// - 任一受覆盖文件增删或元信息变动均立即回退全量 `digest_dir`。
pub fn digest_dir_cached(
    path: &Path,
    manifest: &Manifest,
    index: &mut ScanIndex,
    force_full_verify: bool,
) -> Result<(String, bool), ScanError> {
    let stats = collect_plugin_stats(path, manifest)?;
    let dir_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default()
        .to_string();
    if !force_full_verify
        && let Some(cached) = index.entries.get(&manifest.id)
        && cached.dir_name == dir_name
        && cached.files == stats
    {
        return Ok((cached.combined_sha256.clone(), true));
    }
    let sha = digest_dir(path, manifest)?;
    index.entries.insert(
        manifest.id.clone(),
        ScanIndexEntry {
            dir_name,
            files: stats,
            combined_sha256: sha.clone(),
        },
    );
    Ok((sha, false))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(pairs: &[(&str, &str)]) -> BTreeMap<String, Vec<u8>> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.as_bytes().to_vec()))
            .collect()
    }

    #[test]
    fn hash_is_independent_of_insertion_order() {
        // 同一份插件在不同机器上遍历顺序不同，哈希必须一致。
        let a = combine_sha256(&files(&[("plugin.toml", "a"), ("plugin.wasm", "b")]));
        let b = combine_sha256(&files(&[("plugin.wasm", "b"), ("plugin.toml", "a")]));
        assert_eq!(a, b);
    }

    #[test]
    fn hash_changes_when_content_changes() {
        let a = combine_sha256(&files(&[("plugin.toml", "a")]));
        let b = combine_sha256(&files(&[("plugin.toml", "a ")]));
        assert_ne!(a, b);
    }

    #[test]
    fn hash_changes_when_only_path_changes() {
        let a = combine_sha256(&files(&[("plugin.toml", "x")]));
        let b = combine_sha256(&files(&[("assets/plugin.toml", "x")]));
        assert_ne!(a, b);
    }

    #[test]
    fn hash_does_not_confuse_boundaries() {
        // 长度前缀的用途：`("ab","c")` 与 `("a","bc")` 不能撞哈希。
        let a = combine_sha256(&files(&[("ab", "c")]));
        let b = combine_sha256(&files(&[("a", "bc")]));
        assert_ne!(a, b);
    }

    #[test]
    fn empty_set_is_stable() {
        assert_eq!(
            combine_sha256(&BTreeMap::new()),
            combine_sha256(&BTreeMap::new())
        );
    }

    #[test]
    fn scan_root_preserves_abi_0_1_manifests_in_incompatible_for_upgrade() {
        let root = tempfile::tempdir().expect("tempdir");
        let legacy_dir = root.path().join("provider-std");
        std::fs::create_dir_all(&legacy_dir).expect("mkdir");
        std::fs::write(
            legacy_dir.join("plugin.toml"),
            r#"
schema_version = 1
id = "provider-std"
name = "Standard Model Providers"
version = "0.1.0"
abi_version = "0.1"
decl_version = "0.1"
kind = "wasm"
activation = "lazy"
repository = "https://github.com/ZenAppDev/zenpie-plugins"
description = "legacy 0.1 ABI plugin"

[[modules]]
slot = "provider"
name = "default"
cardinality = "multi"
"#,
        )
        .expect("write plugin.toml");
        std::fs::write(legacy_dir.join("plugin.wasm"), b"\0asm\x01\0\0\0").expect("write wasm");

        // Broken TOML must stay only in failures, never in incompatible.
        let broken_dir = root.path().join("broken");
        std::fs::create_dir_all(&broken_dir).expect("mkdir broken");
        std::fs::write(broken_dir.join("plugin.toml"), "not = [valid").expect("write broken");

        let report = scan_root(root.path(), &HostPolicy::default());
        assert!(
            report.plugins.is_empty(),
            "ABI 0.1 must never enter runnable plugins"
        );
        assert_eq!(report.failures.len(), 2);
        assert_eq!(report.incompatible.len(), 1);
        let (inc_dir, inc_err) = &report.incompatible[0];
        assert_eq!(inc_dir.manifest.id, "provider-std");
        assert_eq!(inc_dir.manifest.version, "0.1.0");
        assert_eq!(inc_dir.path, legacy_dir);
        assert!(matches!(
            inc_err,
            ScanError::InvalidManifest {
                source: ManifestError::IncompatibleAbiVersion { .. },
                ..
            }
        ));
    }
}
