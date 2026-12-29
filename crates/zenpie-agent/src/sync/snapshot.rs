use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zenpie_x::crypto::sha256_hex;

use super::skill::stream_hash_and_probe;
use super::types::{FileChange, SyncError};
use super::{io, is_symlink_or_junction, safe_token};

const SNAPSHOT_SCHEMA_V2: u32 = 2;
const BLOBS_SUBDIR: &str = "blobs";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct SnapshotEntry {
    pub(super) path: String,
    pub(super) real: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) before_blob: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) before_sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) after_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct SnapshotFile {
    #[serde(default)]
    pub(super) schema_version: u32,
    pub(super) id: String,
    pub(super) agent: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) entries: Vec<SnapshotEntry>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) changes: Vec<FileChange>,
    #[serde(default)]
    pub(super) created_dirs: Vec<PathBuf>,
}

impl SnapshotFile {
    pub(super) fn normalized_entries(&self) -> Vec<SnapshotEntry> {
        if self.schema_version >= SNAPSHOT_SCHEMA_V2 || !self.entries.is_empty() {
            return self.entries.clone();
        }
        self.changes
            .iter()
            .map(|c| SnapshotEntry {
                path: c.path.clone(),
                real: c.real.clone(),
                before: c.before.clone(),
                before_blob: None,
                before_sha256: c.effective_before_sha256(),
                after_sha256: c.effective_after_sha256(),
            })
            .collect()
    }
}

pub(super) fn write_snapshot(
    snap_dir: &Path,
    id: &str,
    agent: &str,
    changes: &[FileChange],
    created_dirs: &[PathBuf],
) -> Result<SnapshotFile, SyncError> {
    fs::create_dir_all(snap_dir).map_err(io)?;
    let _ = zenpie_x::dirs::restrict_dir(snap_dir);

    let blobs_dir = snap_dir.join(BLOBS_SUBDIR);
    let mut blobs_created = false;
    let mut copied_blobs: BTreeSet<String> = BTreeSet::new();
    let mut entries = Vec::with_capacity(changes.len());

    for c in changes {
        let before_sha = c.effective_before_sha256();
        let after_sha = c.effective_after_sha256();
        let (before_inline, before_blob) = match (&c.before, &before_sha) {
            (Some(text), _) => (Some(text.clone()), None),
            (None, Some(sha)) => {
                if !blobs_created {
                    fs::create_dir_all(&blobs_dir).map_err(io)?;
                    let _ = zenpie_x::dirs::restrict_dir(&blobs_dir);
                    blobs_created = true;
                }
                if !safe_token(sha) {
                    return Err(SyncError::Snapshot(id.to_string()));
                }
                if copied_blobs.insert(sha.clone()) {
                    let blob_path = blobs_dir.join(sha);
                    zenpie_x::atomic_copy_verified(&c.real, &blob_path, sha, false, true).map_err(
                        |e| {
                            if e.kind() == std::io::ErrorKind::InvalidData {
                                SyncError::Stale(c.path.clone())
                            } else {
                                io(e)
                            }
                        },
                    )?;
                }
                (None, Some(sha.clone()))
            }
            (None, None) => (None, None),
        };
        entries.push(SnapshotEntry {
            path: c.path.clone(),
            real: c.real.clone(),
            before: before_inline,
            before_blob,
            before_sha256: before_sha,
            after_sha256: after_sha,
        });
    }

    if blobs_created {
        let _ = zenpie_x::sync_dir(&blobs_dir);
    }

    let snap = SnapshotFile {
        schema_version: SNAPSHOT_SCHEMA_V2,
        id: id.to_string(),
        agent: agent.to_string(),
        entries,
        changes: Vec::new(),
        created_dirs: created_dirs.to_vec(),
    };
    zenpie_x::atomic_write_restricted(
        &snap_dir.join("snapshot.json"),
        &zenpie_x::json::to_vec(&snap).map_err(io)?,
    )
    .map_err(io)?;
    Ok(snap)
}

pub(super) fn disk_file_sha256(path: &Path) -> Result<Option<String>, SyncError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io(e)),
    };
    if is_symlink_or_junction(path, &meta) || !meta.file_type().is_file() {
        return Err(SyncError::Drift(path.display().to_string()));
    }
    let (sha, _, _) = stream_hash_and_probe(path)?;
    Ok(Some(sha))
}

pub(super) fn restore_entry(snap_dir: &Path, entry: &SnapshotEntry) -> Result<(), SyncError> {
    if let Some(blob_name) = &entry.before_blob {
        if !safe_token(blob_name) {
            return Err(SyncError::Snapshot(snap_dir.display().to_string()));
        }
        let blob_path = snap_dir.join(BLOBS_SUBDIR).join(blob_name);
        let expected_sha = entry.before_sha256.as_deref().unwrap_or(blob_name.as_str());
        zenpie_x::atomic_copy_verified(&blob_path, &entry.real, expected_sha, true, false)
            .map_err(io)?;
    } else if let Some(text) = &entry.before {
        zenpie_x::atomic_write(&entry.real, text.as_bytes()).map_err(io)?;
    } else {
        zenpie_x::remove_if_exists(&entry.real).map_err(io)?;
    }
    Ok(())
}

pub(super) fn inline_sha(text: &str) -> String {
    sha256_hex(text.as_bytes())
}
