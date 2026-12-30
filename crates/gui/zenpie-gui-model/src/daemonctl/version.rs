use std::collections::BTreeSet;
use std::path::Path;
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use tokio::process::Command;
use zenpie_x::ipc::Endpoint;
use zenpie_x::json::Value;
use zenpie_x::ota::SemVer;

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
    let Some(r) = running_version.and_then(normalize_version) else {
        return VersionAlignmentDecision::SkipCheck;
    };
    if let Some(e) = expected_version.and_then(normalize_version) {
        if r == e {
            return VersionAlignmentDecision::AttachMatches;
        }
        let (running, expected) = (r.to_string(), e.to_string());
        if already_attempted_in_session {
            return VersionAlignmentDecision::AttachLoopGuardTriggered { running, expected };
        }
        let bin = binary_version.and_then(normalize_version);
        return if bin == Some(e) {
            VersionAlignmentDecision::RestartToUpgrade { running, expected }
        } else {
            VersionAlignmentDecision::AttachBinaryMismatch {
                running,
                expected,
                binary: bin.map(str::to_string),
            }
        };
    }

    let Some(b) = binary_version.and_then(normalize_version) else {
        return VersionAlignmentDecision::SkipCheck;
    };
    if r == b {
        return VersionAlignmentDecision::AttachMatches;
    }
    let (Some(run_sv), Some(bin_sv)) = (SemVer::parse(r), SemVer::parse(b)) else {
        return VersionAlignmentDecision::SkipCheck;
    };
    if bin_sv <= run_sv {
        return VersionAlignmentDecision::SkipCheck;
    }
    let (running, expected) = (r.to_string(), b.to_string());
    if already_attempted_in_session {
        VersionAlignmentDecision::AttachLoopGuardTriggered { running, expected }
    } else {
        VersionAlignmentDecision::RestartToUpgrade { running, expected }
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
    let Some(run) = status_ver(running_status) else {
        return VersionAlignmentDecision::SkipCheck;
    };
    if let Some(exp) = expected_version.and_then(normalize_version) {
        if run == exp {
            return VersionAlignmentDecision::AttachMatches;
        }
        if has_attempted_upgrade(endpoint, exp) {
            return decide_version_alignment(Some(run), Some(exp), None, true);
        }
        let bv = probe_binary_version(bin).await;
        return decide_version_alignment(Some(run), Some(exp), bv.as_deref(), false);
    }

    let Some(bv) = probe_binary_version(bin).await else {
        return VersionAlignmentDecision::SkipCheck;
    };
    let attempted = normalize_version(&bv).is_some_and(|b| has_attempted_upgrade(endpoint, b));
    decide_version_alignment(Some(run), None, Some(&bv), attempted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn implicit_expected_restarts_when_on_disk_binary_is_newer() {
        assert_eq!(
            decide_version_alignment(Some("0.4.0-rc.7"), None, Some("0.4.1-rc.2"), false),
            VersionAlignmentDecision::RestartToUpgrade {
                running: "0.4.0-rc.7".into(),
                expected: "0.4.1-rc.2".into(),
            }
        );
        assert_eq!(
            decide_version_alignment(Some("v0.4.0-rc.12"), None, Some("v0.4.0"), false),
            VersionAlignmentDecision::RestartToUpgrade {
                running: "0.4.0-rc.12".into(),
                expected: "0.4.0".into(),
            }
        );
    }

    #[test]
    fn implicit_expected_never_downgrades_newer_running_daemon() {
        assert_eq!(
            decide_version_alignment(Some("0.4.2"), None, Some("0.4.1-rc.2"), false),
            VersionAlignmentDecision::SkipCheck
        );
    }

    #[test]
    fn implicit_expected_attaches_when_versions_match() {
        assert_eq!(
            decide_version_alignment(Some("v0.4.1-rc.2"), None, Some("0.4.1-rc.2"), false),
            VersionAlignmentDecision::AttachMatches
        );
    }

    #[test]
    fn implicit_expected_honors_loop_guard_and_skips_non_semver() {
        assert_eq!(
            decide_version_alignment(Some("0.4.0-rc.7"), None, Some("0.4.1-rc.2"), true),
            VersionAlignmentDecision::AttachLoopGuardTriggered {
                running: "0.4.0-rc.7".into(),
                expected: "0.4.1-rc.2".into(),
            }
        );
        assert_eq!(
            decide_version_alignment(Some("dev"), None, Some("0.4.1-rc.2"), false),
            VersionAlignmentDecision::SkipCheck
        );
        assert_eq!(
            decide_version_alignment(Some("0.4.0-rc.7"), None, None, false),
            VersionAlignmentDecision::SkipCheck
        );
    }

    #[test]
    fn explicit_expected_keeps_exact_match_semantics() {
        assert_eq!(
            decide_version_alignment(Some("0.4.0"), Some("0.4.1"), Some("0.4.1"), false),
            VersionAlignmentDecision::RestartToUpgrade {
                running: "0.4.0".into(),
                expected: "0.4.1".into(),
            }
        );
        assert_eq!(
            decide_version_alignment(Some("0.4.0"), Some("0.4.1"), Some("0.4.0"), false),
            VersionAlignmentDecision::AttachBinaryMismatch {
                running: "0.4.0".into(),
                expected: "0.4.1".into(),
                binary: Some("0.4.0".into()),
            }
        );
        assert_eq!(
            decide_version_alignment(Some("0.4.1"), Some("0.4.1"), Some("0.4.0"), false),
            VersionAlignmentDecision::AttachMatches
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn evaluate_version_alignment_upgrades_stale_daemon_without_explicit_expected() {
        use std::os::unix::fs::PermissionsExt;

        let dir =
            std::env::temp_dir().join(format!("zenpie-version-align-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        let fake_bin = dir.join("zenpie");
        std::fs::write(&fake_bin, "#!/bin/sh\necho 'zenpie 0.4.1-rc.2'\n")
            .expect("write fake zenpie script");
        std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755))
            .expect("chmod fake zenpie script");

        let ep = Endpoint::for_runtime(&dir);
        let stale = zenpie_x::json::json!({ "version": "0.4.0-rc.7" });
        assert_eq!(
            evaluate_version_alignment(&ep, &stale, None, &fake_bin).await,
            VersionAlignmentDecision::RestartToUpgrade {
                running: "0.4.0-rc.7".into(),
                expected: "0.4.1-rc.2".into(),
            }
        );

        mark_upgrade_attempted(&ep, "0.4.1-rc.2");
        assert_eq!(
            evaluate_version_alignment(&ep, &stale, None, &fake_bin).await,
            VersionAlignmentDecision::AttachLoopGuardTriggered {
                running: "0.4.0-rc.7".into(),
                expected: "0.4.1-rc.2".into(),
            }
        );

        let newer = zenpie_x::json::json!({ "version": "0.4.2" });
        assert_eq!(
            evaluate_version_alignment(&ep, &newer, None, &fake_bin).await,
            VersionAlignmentDecision::SkipCheck
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
