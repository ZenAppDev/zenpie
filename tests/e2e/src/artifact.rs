use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

static ARTIFACT_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactPolicy {
    pub keep_always: bool,
    pub output_root: Option<PathBuf>,
}

impl ArtifactPolicy {
    pub fn from_env() -> Self {
        let keep_always = std::env::var("ZENPIE_E2E_KEEP_ARTIFACTS")
            .ok()
            .is_some_and(|v| {
                matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
            });
        let output_root = std::env::var_os("ZENPIE_E2E_ARTIFACT_DIR")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        Self {
            keep_always,
            output_root,
        }
    }

    pub fn should_preserve(&self, panicking: bool) -> Option<(&'static str, PathBuf)> {
        if self.keep_always {
            let root = self
                .output_root
                .clone()
                .unwrap_or_else(|| std::env::temp_dir().join("zenpie-e2e-artifacts"));
            return Some(("keep_artifacts_env", root));
        }
        if panicking {
            let root = self
                .output_root
                .clone()
                .unwrap_or_else(|| std::env::temp_dir().join("zenpie-e2e-artifacts"));
            return Some(("scenario_panic", root));
        }
        None
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DiagnosticSnapshot {
    pub scenario_id: String,
    pub preserve_reason: String,
    pub host_version: String,
    pub allow_dylib_plugins: bool,
    pub active_plugins: Vec<String>,
    pub timeline: Vec<String>,
    pub last_scanned_plugins: Vec<String>,
    pub last_scan_failures: Vec<String>,
    pub last_gate_outcomes: BTreeMap<String, String>,
    pub active_bus_routes: BTreeMap<String, String>,
}

pub fn persist_workspace_artifact(
    output_root: &Path,
    workspace_root: &Path,
    snapshot: &DiagnosticSnapshot,
) -> std::io::Result<PathBuf> {
    let sanitized = sanitize_id(&snapshot.scenario_id);
    let ts_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let pid = std::process::id();
    let seq = ARTIFACT_SEQ.fetch_add(1, Ordering::Relaxed);
    let target_dir = output_root.join(format!("{sanitized}-{ts_ms}-{pid}-{seq}"));

    fs::create_dir_all(&target_dir)?;
    let json = serde_json::to_vec_pretty(snapshot).map_err(std::io::Error::other)?;
    fs::write(target_dir.join("diagnosis.json"), json)?;

    let ws_copy = target_dir.join("workspace");
    copy_dir_recursive(workspace_root, &ws_copy)?;
    Ok(target_dir)
}

fn sanitize_id(raw: &str) -> String {
    let out: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() {
        "unnamed-scenario".to_string()
    } else {
        out
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    if !src.is_dir() {
        return Ok(());
    }
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if file_type.is_symlink() {
            let target = fs::read_link(&from)
                .map(|p| p.display().to_string())
                .unwrap_or_else(|_| "<unreadable>".to_string());
            let marker = dst.join(format!(
                "{}.symlink.txt",
                entry.file_name().to_string_lossy()
            ));
            fs::write(marker, format!("symlink -> {target}\n"))?;
        } else if file_type.is_dir() {
            copy_dir_recursive(&from, &to)?;
        } else if file_type.is_file() {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}
