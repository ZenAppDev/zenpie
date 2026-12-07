//! Stage 0/1：静态扫描与确定性摘要（03-plugin-abi.md §7）。
//!
//! 关键约束：**只读 `plugin.toml`，绝不执行任何插件代码**。
//! 联合 SHA-256 必须与遍历顺序无关，否则同一份插件在不同机器上会得到不同哈希，
//! 信任账本就失效了。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::{HostPolicy, Manifest, ScanError};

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
    /// 失败项与原因，不阻断其它插件的加载。
    pub failures: Vec<(PathBuf, ScanError)>,
}

/// 计算文件集合的联合 SHA-256。
///
/// 规则（§7 Stage 0/1）：按**相对路径的字节序**排序后依次喂入
/// `相对路径长度 + 路径 + 文件长度 + 内容`，保证与文件系统遍历顺序无关。
pub fn combine_sha256(files: &BTreeMap<String, Vec<u8>>) -> String {
    let mut hasher = Sha256::new();
    for (path, bytes) in files {
        hasher.update((path.len() as u64).to_le_bytes());
        hasher.update(path.as_bytes());
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update(bytes);
    }
    format!("{:x}", hasher.finalize())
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
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();

    for dir in dirs {
        match scan_dir(&dir, policy) {
            Ok((plugin, _)) => report.plugins.push(plugin),
            Err(err) => report.failures.push((dir, err)),
        }
    }
    report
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
}
