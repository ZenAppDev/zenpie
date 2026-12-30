use std::collections::BTreeSet;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use tokio::process::Command;
use zenpie_x::ipc::Endpoint;
use zenpie_x::json::Value;

const BINARY_VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
static UPGRADE_ATTEMPTS: OnceLock<Mutex<BTreeSet<(String, String)>>> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VersionAlignmentDecision {
    SkipCheck,
    AttachMatches,
    RestartToUpgrade {
        running: String,
        expected: String,
    },
    AttachBinaryMismatch {
        running: String,
        expected: String,
        binary: Option<String>,
    },
    AttachLoopGuardTriggered {
        running: String,
        expected: String,
    },
}

pub fn normalize_version(raw: &str) -> Option<&str> {
    let t = raw.trim();
    let s = t.strip_prefix(['v', 'V']).unwrap_or(t).trim();
    (!s.is_empty()).then_some(s)
}

fn norm_or(raw: &str) -> String {
    normalize_version(raw).unwrap_or(raw).to_string()
}

fn status_ver(status: &Value) -> Option<&str> {
    status
        .get("version")
        .and_then(Value::as_str)
        .and_then(normalize_version)
}

fn looks_like_ver(tok: &str) -> Option<&str> {
    normalize_version(tok)
        .filter(|v| v.as_bytes().first().is_some_and(u8::is_ascii_digit) && v.contains('.'))
}

pub fn parse_daemon_version_output(stdout: &str) -> Option<String> {
    let trimmed = stdout.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with('{')
        && let Ok(val) = zenpie_x::json::from_str::<Value>(trimmed)
        && let Some(n) = status_ver(&val)
    {
        return Some(n.to_string());
    }
    let first = trimmed.lines().find(|l| !l.trim().is_empty())?.trim();
    let tokens: Vec<&str> = first.split_whitespace().collect();
    let cand = match tokens.as_slice() {
        [single] => Some(*single),
        [a, b, ..] if a.eq_ignore_ascii_case("zenpie") => Some(*b),
        many => many
            .iter()
            .rev()
            .copied()
            .find(|t| looks_like_ver(t).is_some()),
    }?;
    looks_like_ver(cand).map(str::to_string)
}

pub fn decide_version_alignment(
    running_version: Option<&str>,
    expected_version: Option<&str>,
    binary_version: Option<&str>,
    already_attempted_in_session: bool,
) -> VersionAlignmentDecision {
    let (Some(r), Some(e)) = (
        running_version.and_then(normalize_version),
        expected_version.and_then(normalize_version),
    ) else {
        return VersionAlignmentDecision::SkipCheck;
    };
    if r == e {
        return VersionAlignmentDecision::AttachMatches;
    }
    let (running, expected) = (r.to_string(), e.to_string());
    if already_attempted_in_session {
        return VersionAlignmentDecision::AttachLoopGuardTriggered { running, expected };
    }
    let bin = binary_version.and_then(normalize_version);
    if bin == Some(e) {
        VersionAlignmentDecision::RestartToUpgrade { running, expected }
    } else {
        VersionAlignmentDecision::AttachBinaryMismatch {
            running,
            expected,
            binary: bin.map(str::to_string),
        }
    }
}

fn with_attempts<R>(
    ep: &Endpoint,
    ver: &str,
    f: impl FnOnce(&mut BTreeSet<(String, String)>, (String, String)) -> R,
) -> R {
    let set = UPGRADE_ATTEMPTS.get_or_init(|| Mutex::new(BTreeSet::new()));
    let mut guard = set
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f(&mut guard, (ep.display(), norm_or(ver)))
}

fn has_attempted_upgrade(ep: &Endpoint, ver: &str) -> bool {
    with_attempts(ep, ver, |s, k| s.contains(&k))
}

pub fn mark_upgrade_attempted(endpoint: &Endpoint, expected_version: &str) {
    with_attempts(endpoint, expected_version, |s, k| {
        s.insert(k);
    });
}

pub fn probe_binary_version_blocking(bin: &Path) -> Option<String> {
    if !bin.is_file() {
        return None;
    }
    let mut cmd = std::process::Command::new(bin);
    zenpie_x::process::configure_no_window(&mut cmd);
    let out = cmd
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| parse_daemon_version_output(&String::from_utf8_lossy(&out.stdout)))
        .flatten()
}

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
    let out = tokio::time::timeout(BINARY_VERSION_PROBE_TIMEOUT, cmd.output())
        .await
        .ok()?
        .ok()?;
    out.status
        .success()
        .then(|| parse_daemon_version_output(&String::from_utf8_lossy(&out.stdout)))
        .flatten()
}

pub async fn evaluate_version_alignment(
    endpoint: &Endpoint,
    running_status: &Value,
    expected_version: Option<&str>,
    bin: &Path,
) -> VersionAlignmentDecision {
    let (Some(exp), Some(run)) = (
        expected_version.and_then(normalize_version),
        status_ver(running_status),
    ) else {
        return VersionAlignmentDecision::SkipCheck;
    };
    if run == exp {
        return VersionAlignmentDecision::AttachMatches;
    }
    if has_attempted_upgrade(endpoint, exp) {
        return decide_version_alignment(Some(run), Some(exp), None, true);
    }
    let bv = probe_binary_version(bin).await;
    decide_version_alignment(Some(run), Some(exp), bv.as_deref(), false)
}
