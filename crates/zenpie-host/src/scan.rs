use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use zenpie_x::crypto::Sha256Hasher;

use crate::{HostPolicy, Manifest, ManifestError, ScanError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginDir {
    pub path: PathBuf,
    pub manifest: Manifest,
    pub dir_name_matches_id: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanReport {
    pub plugins: Vec<PluginDir>,
    pub incompatible: Vec<(PluginDir, ScanError)>,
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

pub fn digest_dir(path: &Path, manifest: &Manifest) -> Result<String, ScanError> {
    let mut paths: BTreeMap<String, std::path::PathBuf> = BTreeMap::new();
    record_regular_file(&path.join("plugin.toml"), "plugin.toml", &mut paths)?;
    for entry in manifest.entry_files() {
        record_regular_file(&path.join(entry), entry, &mut paths)?;
    }

    let assets = path.join("assets");
    match std::fs::symlink_metadata(&assets) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(ScanError::Symlink {
                path: assets.display().to_string(),
            });
        }
        Ok(meta) if meta.is_dir() => walk_regular_files(&assets, "assets", &mut |abs, child| {
            record_regular_file(abs, child, &mut paths)
        })?,
        Ok(_) => {
            return Err(ScanError::Io {
                path: assets.display().to_string(),
                reason: "assets 必须是目录".to_string(),
            });
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_error(&assets, &e)),
    }
    let mut hasher = Sha256Hasher::new();
    let mut buf = vec![0u8; 64 * 1024];
    for (rel, abs) in paths {
        let meta = std::fs::metadata(&abs).map_err(|e| io_error(&abs, &e))?;
        hasher.update((rel.len() as u64).to_le_bytes());
        hasher.update(rel.as_bytes());
        hasher.update(meta.len().to_le_bytes());
        let mut file = std::fs::File::open(&abs).map_err(|e| io_error(&abs, &e))?;
        loop {
            let n = std::io::Read::read(&mut file, &mut buf).map_err(|e| io_error(&abs, &e))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
    }
    Ok(hasher.finalize_hex())
}

fn record_regular_file(
    abs: &Path,
    rel: &str,
    files: &mut BTreeMap<String, std::path::PathBuf>,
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
    files.insert(rel.to_string(), abs.to_path_buf());
    Ok(())
}

fn io_error(path: &Path, err: &std::io::Error) -> ScanError {
    ScanError::Io {
        path: path.display().to_string(),
        reason: err.to_string(),
    }
}

fn walk_regular_files(
    dir: &Path,
    rel: &str,
    on_file: &mut impl FnMut(&Path, &str) -> Result<(), ScanError>,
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
        let file_type = entry.file_type().map_err(|e| io_error(&abs, &e))?;
        if file_type.is_symlink() {
            return Err(ScanError::Symlink {
                path: abs.display().to_string(),
            });
        } else if file_type.is_dir() {
            walk_regular_files(&abs, &child, on_file)?;
        } else {
            on_file(&abs, &child)?;
        }
    }
    Ok(())
}

pub fn scan_dir(path: &Path, policy: &HostPolicy) -> Result<PluginDir, ScanError> {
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

    Ok(PluginDir {
        path: path.to_path_buf(),
        manifest,
        dir_name_matches_id,
    })
}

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
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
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
            Ok(plugin) => report.plugins.push(plugin),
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStat {
    pub rel_path: String,
    pub size: u64,
    pub mtime_secs: u64,
    pub mtime_nanos: u32,
    #[serde(default)]
    pub ctime_secs: i64,
    #[serde(default)]
    pub ctime_nanos: i64,
    #[serde(default)]
    pub ino: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanIndexEntry {
    pub dir_name: String,
    pub files: Vec<FileStat>,
    pub combined_sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanIndex {
    #[serde(default = "scan_index_schema")]
    pub schema_version: u32,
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
    pub fn load(path: &Path) -> Self {
        zenpie_x::load_cache_json::<Self>(path)
            .filter(|idx| idx.schema_version == 1)
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), ScanError> {
        let bytes = zenpie_x::json::to_vec(self).map_err(|e| ScanError::Io {
            path: path.display().to_string(),
            reason: e.to_string(),
        })?;
        zenpie_x::atomic_write(path, &bytes).map_err(|e| io_error(path, &e))
    }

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
    walk_regular_files(dir, rel, &mut |abs, child| {
        stat_regular_file(abs, child, out)
    })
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
