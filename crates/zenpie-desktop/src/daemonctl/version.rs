//! Local managed `zenpie` daemon version probing, alignment decisions, and startup draining.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::Value;
use tokio::process::Command;
use zenpie_x::dirs::Dirs;
use zenpie_x::ipc::Endpoint;

use super::DaemonError;
use super::lifecycle::{
    IpcProbe, block_on_current_thread, drain_stale_daemon_for_upgrade, probe_ipc_state,
    stop_daemon_on_endpoint, wait_for_endpoint_released,
};

/// Timeout for probing the on-disk `zenpie --version` binary before attempting auto-upgrade.
const BINARY_VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// Session-scoped guard preventing infinite auto-upgrade restart loops for the same
/// `(ipc_endpoint, expected_version)` pair.
static UPGRADE_ATTEMPTS: OnceLock<Mutex<BTreeSet<(String, String)>>> = OnceLock::new();

/// Decision for attaching to an already-running local `zenpie` when checking version alignment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionAlignmentDecision {
    /// Skip version check (no expected version configured or daemon did not report a version).
    SkipCheck,
    /// Running local daemon already matches the expected desktop version; attach normally.
    AttachMatches,
    /// Running version differs, and the on-disk `zenpie` binary matches `expected_version`
    /// (and no auto-upgrade restart has been attempted for this endpoint/version in this session).
    RestartToUpgrade {
        /// Version currently reported by the running local daemon.
        running: String,
        /// Target version verified on disk and expected by desktop.
        expected: String,
    },
    /// Running version differs, but the on-disk `zenpie` binary is missing, unreadable, or does
    /// not match `expected_version`; attach instead of entering a futile restart loop.
    AttachBinaryMismatch {
        /// Version currently reported by the running local daemon.
        running: String,
        /// Version expected by desktop.
        expected: String,
        /// Version reported by the on-disk `zenpie` binary, if probed successfully.
        binary: Option<String>,
    },
    /// Running version still differs after an auto-upgrade restart was already attempted in
    /// this session; attach to prevent an infinite restart loop.
    AttachLoopGuardTriggered {
        /// Version currently reported by the running local daemon.
        running: String,
        /// Version expected by desktop.
        expected: String,
    },
}

/// Outcome of pre-startup local daemon version alignment (`align_running_daemon_version`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AlignOutcome {
    /// No local `zenpie` is currently listening on IPC.
    NotRunning,
    /// Running local `zenpie` already matches `expected_version` (or version check was skipped).
    UpToDate,
    /// Stale local `zenpie` was detected and cleanly stopped so desktop can spawn the new binary.
    DrainedStale {
        /// Old version reported by the stopped daemon.
        from_version: String,
        /// New version verified on disk and expected by desktop.
        to_version: String,
    },
    /// Mismatch detected, but auto-restart was skipped (binary mismatch or loop guard).
    Skipped(VersionAlignmentDecision),
}

/// Normalize a version string for equality comparison (`" v0.4.4 "` -> `"0.4.4"`).
pub fn normalize_version(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed)
        .trim();
    if stripped.is_empty() {
        None
    } else {
        Some(stripped)
    }
}

/// Parse a daemon version from `zenpie --version` (`"zenpie 0.0.1"`) or `zenpie version --json`.
pub fn parse_daemon_version_output(stdout: &str) -> Option<String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{')
        && let Ok(val) = serde_json::from_str::<Value>(trimmed)
        && let Some(ver) = val.get("version").and_then(Value::as_str)
        && let Some(norm) = normalize_version(ver)
    {
        return Some(norm.to_string());
    }
    let first_line = trimmed.lines().find(|l| !l.trim().is_empty())?.trim();
    let tokens: Vec<&str> = first_line.split_whitespace().collect();
    let looks_like_version = |tok: &str| {
        normalize_version(tok).is_some_and(|v| {
            v.as_bytes().first().is_some_and(u8::is_ascii_digit) && v.contains('.')
        })
    };
    let candidate = match tokens.as_slice() {
        [single] => Some(*single),
        [first, second, ..] if first.eq_ignore_ascii_case("zenpie") => Some(*second),
        many => many
            .iter()
            .rev()
            .copied()
            .find(|tok| looks_like_version(tok)),
    }?;
    let norm = normalize_version(candidate)?;
    if norm.as_bytes().first().is_some_and(u8::is_ascii_digit) && norm.contains('.') {
        Some(norm.to_string())
    } else {
        None
    }
}

/// Pure decision function for local `zenpie` version alignment on startup / attach.
pub fn decide_version_alignment(
    running_version: Option<&str>,
    expected_version: Option<&str>,
    binary_version: Option<&str>,
    already_attempted_in_session: bool,
) -> VersionAlignmentDecision {
    let (Some(running), Some(expected)) = (
        running_version.and_then(normalize_version),
        expected_version.and_then(normalize_version),
    ) else {
        return VersionAlignmentDecision::SkipCheck;
    };
    if running == expected {
        return VersionAlignmentDecision::AttachMatches;
    }
    if already_attempted_in_session {
        return VersionAlignmentDecision::AttachLoopGuardTriggered {
            running: running.to_string(),
            expected: expected.to_string(),
        };
    }
    let bin_norm = binary_version.and_then(normalize_version);
    if bin_norm == Some(expected) {
        VersionAlignmentDecision::RestartToUpgrade {
            running: running.to_string(),
            expected: expected.to_string(),
        }
    } else {
        VersionAlignmentDecision::AttachBinaryMismatch {
            running: running.to_string(),
            expected: expected.to_string(),
            binary: bin_norm.map(str::to_string),
        }
    }
}

fn upgrade_attempt_key(endpoint: &Endpoint, expected_version: &str) -> (String, String) {
    (
        endpoint.display(),
        normalize_version(expected_version)
            .unwrap_or(expected_version)
            .to_string(),
    )
}

fn has_attempted_upgrade(endpoint: &Endpoint, expected_version: &str) -> bool {
    let set = UPGRADE_ATTEMPTS.get_or_init(|| Mutex::new(BTreeSet::new()));
    let key = upgrade_attempt_key(endpoint, expected_version);
    set.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(&key)
}

pub(super) fn mark_upgrade_attempted(endpoint: &Endpoint, expected_version: &str) {
    let set = UPGRADE_ATTEMPTS.get_or_init(|| Mutex::new(BTreeSet::new()));
    let key = upgrade_attempt_key(endpoint, expected_version);
    set.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(key);
}

/// Probe the version reported by a local `zenpie` binary on disk via `<bin> --version`.
///
/// Uses `CREATE_NO_WINDOW` on Windows so GUI desktop processes never flash a console window.
pub async fn probe_binary_version(bin: &Path) -> Option<String> {
    if !bin.is_file() {
        return None;
    }
    let mut cmd = Command::new(bin);
    zenpie_x::process::configure_tokio_no_window(&mut cmd);
    cmd.arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let output = tokio::time::timeout(BINARY_VERSION_PROBE_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_daemon_version_output(&String::from_utf8_lossy(&output.stdout))
}

pub(super) async fn evaluate_version_alignment(
    endpoint: &Endpoint,
    running_status: &Value,
    expected_version: Option<&str>,
    bin: &Path,
) -> VersionAlignmentDecision {
    let running_ver = running_status.get("version").and_then(Value::as_str);
    let Some(expected) = expected_version.and_then(normalize_version) else {
        return VersionAlignmentDecision::SkipCheck;
    };
    let Some(running) = running_ver.and_then(normalize_version) else {
        return VersionAlignmentDecision::SkipCheck;
    };
    if running == expected {
        return VersionAlignmentDecision::AttachMatches;
    }
    if has_attempted_upgrade(endpoint, expected) {
        return decide_version_alignment(Some(running), Some(expected), None, true);
    }
    let bin_ver = probe_binary_version(bin).await;
    decide_version_alignment(Some(running), Some(expected), bin_ver.as_deref(), false)
}

/// Inspect any currently running local `zenpie` for `dirs` and, if its version differs from
/// `expected_version` while `bin` on disk matches `expected_version`, cleanly drain the stale
/// daemon and clean up unlocked `.zenpie-previous*` backups before desktop spawns the new version.
///
/// Only touches the local managed daemon via local IPC — never contacts remote federated nodes.
pub async fn align_running_daemon_version(
    dirs: &Dirs,
    bin: &Path,
    expected_version: &str,
    deadline: Duration,
) -> Result<AlignOutcome, DaemonError> {
    let endpoint = Endpoint::for_runtime(&dirs.runtime);
    let legacy_endpoint = Endpoint::for_legacy_runtime(&dirs.runtime);
    let (probed_endpoint, running_status, is_legacy_endpoint) =
        match probe_ipc_state(&endpoint).await {
            IpcProbe::Ready(status) => {
                legacy_endpoint.cleanup_stale_socket().await;
                (endpoint, status, false)
            }
            IpcProbe::Stopping | IpcProbe::Busy => {
                let _ = wait_for_endpoint_released(
                    &endpoint,
                    &[],
                    None,
                    Some(bin),
                    deadline.min(Duration::from_secs(5)),
                    false,
                )
                .await;
                return Ok(AlignOutcome::NotRunning);
            }
            IpcProbe::Starting => return Ok(AlignOutcome::NotRunning),
            IpcProbe::NotRunning => match probe_ipc_state(&legacy_endpoint).await {
                IpcProbe::Ready(legacy_status) => (legacy_endpoint, legacy_status, true),
                IpcProbe::Starting | IpcProbe::Stopping | IpcProbe::Busy => {
                    let _ = stop_daemon_on_endpoint(
                        &legacy_endpoint,
                        &dirs.runtime,
                        Some(bin),
                        deadline.min(Duration::from_secs(5)),
                    )
                    .await;
                    return Ok(AlignOutcome::NotRunning);
                }
                IpcProbe::NotRunning => {
                    legacy_endpoint.cleanup_stale_socket().await;
                    return Ok(AlignOutcome::NotRunning);
                }
            },
        };
    let decision = evaluate_version_alignment(
        &probed_endpoint,
        &running_status,
        Some(expected_version),
        bin,
    )
    .await;
    match decision {
        VersionAlignmentDecision::SkipCheck | VersionAlignmentDecision::AttachMatches
            if !is_legacy_endpoint =>
        {
            Ok(AlignOutcome::UpToDate)
        }
        VersionAlignmentDecision::RestartToUpgrade { running, expected } => {
            mark_upgrade_attempted(&probed_endpoint, &expected);
            tracing::info!(
                running_version = %running,
                expected_version = %expected,
                legacy_ipc = is_legacy_endpoint,
                bin = %bin.display(),
                "detected stale local zenpie on startup; draining so desktop spawns updated version"
            );
            drain_stale_daemon_for_upgrade(
                &probed_endpoint,
                &running_status,
                &dirs.data,
                bin,
                deadline,
            )
            .await?;
            Ok(AlignOutcome::DrainedStale {
                from_version: running,
                to_version: expected,
            })
        }
        VersionAlignmentDecision::SkipCheck | VersionAlignmentDecision::AttachMatches
            if is_legacy_endpoint =>
        {
            // Any daemon still listening on legacy `zenpied` cannot be attached via `zenpie` IPC;
            // drain it once per session whenever the on-disk binary is a valid executable.
            let expected_norm = normalize_version(expected_version)
                .unwrap_or(expected_version)
                .to_string();
            if !has_attempted_upgrade(&probed_endpoint, &expected_norm) && bin.is_file() {
                mark_upgrade_attempted(&probed_endpoint, &expected_norm);
                let from_version = running_status
                    .get("version")
                    .and_then(Value::as_str)
                    .and_then(normalize_version)
                    .unwrap_or("legacy")
                    .to_string();
                drain_stale_daemon_for_upgrade(
                    &probed_endpoint,
                    &running_status,
                    &dirs.data,
                    bin,
                    deadline,
                )
                .await?;
                return Ok(AlignOutcome::DrainedStale {
                    from_version,
                    to_version: expected_norm,
                });
            }
            Ok(AlignOutcome::Skipped(decision))
        }
        other => {
            tracing::warn!(
                decision = ?other,
                bin = %bin.display(),
                "skipping automatic local zenpie restart"
            );
            Ok(AlignOutcome::Skipped(other))
        }
    }
}

/// Blocking wrapper around [`align_running_daemon_version`] for `main.rs` startup alignment.
pub fn align_running_daemon_version_blocking(
    dirs: &Dirs,
    bin: &Path,
    expected_version: &str,
    deadline: Duration,
) -> Result<AlignOutcome, DaemonError> {
    block_on_current_thread(align_running_daemon_version(
        dirs,
        bin,
        expected_version,
        deadline,
    ))
}
