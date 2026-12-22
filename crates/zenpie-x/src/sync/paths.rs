use serde_json::Value;

use super::SyncError;
pub use crate::crypto::sha256_hex;
use crate::dirs::Dirs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathContext {
    pub home: String,
    pub zenpie_home: String,
    pub repo_root: Option<String>,
    pub is_windows: bool,
}

impl PathContext {
    pub fn current(dirs: &Dirs, repo_root: Option<String>) -> Self {
        let home = crate::dirs::home_dir()
            .map(|p| dunce::simplified(&p).to_string_lossy().into_owned())
            .unwrap_or_default();
        let zenpie_home = dunce::simplified(&dirs.root_dir())
            .to_string_lossy()
            .into_owned();
        Self {
            home,
            zenpie_home,
            repo_root,
            is_windows: cfg!(windows),
        }
    }
}

fn to_posix_clean(raw: &str) -> String {
    let stripped = crate::strip_verbatim_prefix(std::path::Path::new(raw.trim()));
    let replaced = stripped.to_string_lossy().replace('\\', "/");
    let trimmed = replaced.trim_end_matches('/');
    if trimmed.is_empty() && replaced.starts_with('/') {
        "/".into()
    } else {
        trimmed.to_string()
    }
}

fn strip_prefix_dir<'a>(path: &'a str, prefix: &str, ignore_case: bool) -> Option<&'a str> {
    if prefix.is_empty() {
        return None;
    }
    let head = path.get(..prefix.len())?;
    let matched = if ignore_case {
        head.eq_ignore_ascii_case(prefix)
    } else {
        head == prefix
    };
    if !matched {
        return None;
    }
    let rest = path.get(prefix.len()..)?;
    if rest.is_empty() {
        Some("")
    } else {
        rest.strip_prefix('/')
    }
}

fn is_windows_drive_abs(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':'
}

fn is_logical_prefix(p: &str) -> bool {
    for prefix in ["$HOME", "$ZENPIE_HOME", "$REPO_ROOT"] {
        if p == prefix || p.starts_with(&format!("{prefix}/")) {
            return true;
        }
    }
    false
}

pub fn sanitize_path(raw: &str, ctx: &PathContext) -> Result<String, SyncError> {
    let clean = to_posix_clean(raw);
    if clean.is_empty() {
        return Ok(String::new());
    }
    if is_logical_prefix(&clean) {
        return Ok(clean);
    }

    let ignore_case = ctx.is_windows || is_windows_drive_abs(&clean);
    let mut candidates: Vec<(&str, String)> = Vec::new();
    if let Some(rr) = &ctx.repo_root {
        let p = to_posix_clean(rr);
        if !p.is_empty() {
            candidates.push(("$REPO_ROOT", p));
        }
    }
    let zh = to_posix_clean(&ctx.zenpie_home);
    if !zh.is_empty() {
        candidates.push(("$ZENPIE_HOME", zh));
    }
    let hm = to_posix_clean(&ctx.home);
    if !hm.is_empty() {
        candidates.push(("$HOME", hm));
    }
    candidates.sort_by_key(|a| std::cmp::Reverse(a.1.len()));

    for (var, prefix) in candidates {
        if let Some(rest) = strip_prefix_dir(&clean, &prefix, ignore_case) {
            return if rest.is_empty() {
                Ok(var.to_string())
            } else {
                Ok(format!("{var}/{rest}"))
            };
        }
    }

    if clean.starts_with('/') || is_windows_drive_abs(&clean) || clean.starts_with("//") {
        return Err(SyncError::UnmappedAbsolutePath(raw.to_string()));
    }

    Ok(clean)
}

pub fn resolve_path(logical: &str, ctx: &PathContext) -> Result<String, SyncError> {
    let clean = to_posix_clean(logical);
    if clean.split('/').any(|seg| seg == "..") {
        return Err(SyncError::ExcludedPath(format!(
            "路径包含非法穿越段 `..`：{logical}"
        )));
    }
    let (expanded, was_expanded) = if let Some(rest) = strip_prefix_dir(&clean, "$REPO_ROOT", false)
    {
        let base = ctx.repo_root.as_deref().unwrap_or(&ctx.home);
        (join_posix(base, rest), true)
    } else if let Some(rest) = strip_prefix_dir(&clean, "$ZENPIE_HOME", false) {
        (join_posix(&ctx.zenpie_home, rest), true)
    } else if let Some(rest) = strip_prefix_dir(&clean, "$HOME", false) {
        (join_posix(&ctx.home, rest), true)
    } else {
        (clean, false)
    };
    if ctx.is_windows && was_expanded {
        Ok(expanded.replace('/', r"\"))
    } else {
        Ok(expanded)
    }
}

fn join_posix(base: &str, rest: &str) -> String {
    let b = to_posix_clean(base);
    if rest.is_empty() {
        b
    } else if b.is_empty() {
        rest.to_string()
    } else {
        format!("{b}/{rest}")
    }
}

pub fn sanitize_value_paths(value: &Value, ctx: &PathContext) -> Result<Value, SyncError> {
    transform_value_paths(value, ctx, true)
}

pub fn resolve_value_paths(value: &Value, ctx: &PathContext) -> Result<Value, SyncError> {
    transform_value_paths(value, ctx, false)
}

fn is_path_key(k: &str) -> bool {
    matches!(
        k,
        "path"
            | "root"
            | "dir"
            | "workspace"
            | "local_path"
            | "project_path"
            | "paths"
            | "extra_roots"
            | "cwd"
    )
}

fn transform_value_paths(
    value: &Value,
    ctx: &PathContext,
    sanitize: bool,
) -> Result<Value, SyncError> {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                let next = if is_path_key(k) {
                    transform_path_leaf(v, ctx, sanitize)?
                } else {
                    transform_value_paths(v, ctx, sanitize)?
                };
                out.insert(k.clone(), next);
            }
            Ok(Value::Object(out))
        }
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(transform_value_paths(item, ctx, sanitize)?);
            }
            Ok(Value::Array(out))
        }
        other => Ok(other.clone()),
    }
}

fn transform_path_leaf(
    value: &Value,
    ctx: &PathContext,
    sanitize: bool,
) -> Result<Value, SyncError> {
    match value {
        Value::String(s) => {
            let converted = if sanitize {
                sanitize_path(s, ctx)?
            } else {
                resolve_path(s, ctx)?
            };
            Ok(Value::String(converted))
        }
        Value::Array(arr) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                out.push(transform_path_leaf(item, ctx, sanitize)?);
            }
            Ok(Value::Array(out))
        }
        other => Ok(other.clone()),
    }
}

fn is_windows_reserved_name(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or(seg);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub fn is_safe_sync_segment(seg: &str) -> bool {
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && !seg.eq_ignore_ascii_case(".git")
        && !seg.contains(':')
        && !seg.ends_with('.')
        && !seg.ends_with(' ')
        && !seg.chars().any(char::is_control)
        && !is_windows_reserved_name(seg)
}

pub fn is_hard_excluded(rel_path: &str) -> bool {
    if rel_path.is_empty()
        || rel_path.contains('\\')
        || rel_path.chars().any(char::is_control)
        || rel_path.starts_with('/')
        || rel_path.ends_with('/')
        || !rel_path.split('/').all(is_safe_sync_segment)
    {
        return true;
    }
    let lower = rel_path.to_ascii_lowercase();
    let forbidden_exact = [
        "data/instance.json",
        "instance.json",
        "data/trust-ledger.toml",
        "trust-ledger.toml",
        "data/agent-trust-ledger.toml",
        "agent-trust-ledger.toml",
        "data/master.key",
        "master.key",
        "data/sync.key",
        "sync.key",
        "data/sync-git.token",
        "sync-git.token",
        "data/desktop-nodes.json",
        "data/desktop-agent-keys.json",
        "desktop-agent-keys.json",
        "data/agent-launchers.json",
        "agent-launchers.json",
        "gateway.json",
        "data/gateway.json",
        "config/network.toml",
        "network.toml",
    ];
    if forbidden_exact.contains(&lower.as_str()) {
        return true;
    }
    let forbidden_prefixes = [
        "data/plugins/",
        "data/update/",
        "data/agent-snapshots/",
        ".rollback/",
        "state/",
        "cache/",
        "logs/",
        "run/",
    ];
    if forbidden_prefixes.iter().any(|pre| lower.starts_with(pre)) {
        return true;
    }
    let forbidden_exts = [".wasm", ".dylib", ".so", ".dll", ".exe", ".key", ".token"];
    if forbidden_exts.iter().any(|ext| lower.ends_with(ext)) {
        return true;
    }
    if lower.contains("admin-key") || lower.contains("admin_key") || lower.contains("trust-ledger")
    {
        return true;
    }
    false
}

pub fn normalize_lf(text: &str) -> Vec<u8> {
    if !text.contains('\r') {
        if text.is_empty() || text.ends_with('\n') {
            return text.as_bytes().to_vec();
        }
        let mut out = Vec::with_capacity(text.len() + 1);
        out.extend_from_slice(text.as_bytes());
        out.push(b'\n');
        return out;
    }
    let mut s = text.replace("\r\n", "\n").replace('\r', "\n");
    if !s.is_empty() && !s.ends_with('\n') {
        s.push('\n');
    }
    s.into_bytes()
}

pub fn canonical_json_bytes(value: &Value) -> Vec<u8> {
    let mut bytes = crate::json::to_vec_pretty(value).unwrap_or_else(|_| b"{}".to_vec());
    if !bytes.is_empty() && !bytes.ends_with(b"\n") {
        bytes.push(b'\n');
    }
    bytes
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn windows_and_posix_path_roundtrip_and_unmapped_rejection() {
        let win = PathContext {
            home: r"C:\Users\Alice".into(),
            zenpie_home: r"C:\Users\Alice\.zenpie".into(),
            repo_root: Some(r"C:\Users\Alice\work\demo".into()),
            is_windows: true,
        };
        let mac = PathContext {
            home: "/Users/alice".into(),
            zenpie_home: "/Users/alice/.zenpie".into(),
            repo_root: Some("/Users/alice/code/demo".into()),
            is_windows: false,
        };

        assert_eq!(
            sanitize_path(r"\\?\C:\Users\Alice\projects\app", &win).expect("sanitize win home"),
            "$HOME/projects/app"
        );
        assert_eq!(
            sanitize_path(r"C:\Users\Alice\work\demo\src", &win).expect("sanitize win repo"),
            "$REPO_ROOT/src"
        );
        assert_eq!(
            resolve_path("$HOME/projects/app", &mac).expect("resolve mac"),
            "/Users/alice/projects/app"
        );
        assert_eq!(
            resolve_path("$HOME/projects/app", &win).expect("resolve win"),
            r"C:\Users\Alice\projects\app"
        );

        assert!(matches!(
            sanitize_path(r"D:\secret\private.pem", &win),
            Err(SyncError::UnmappedAbsolutePath(_))
        ));
        assert!(matches!(
            sanitize_path("/Volumes/ExternalDisk/secret", &mac),
            Err(SyncError::UnmappedAbsolutePath(_))
        ));
    }

    #[test]
    fn hard_exclude_and_canonical_json_stability() {
        assert!(is_hard_excluded("data/instance.json"));
        assert!(is_hard_excluded("data/trust-ledger.toml"));
        assert!(is_hard_excluded("data/master.key"));
        assert!(is_hard_excluded("data/sync.key"));
        assert!(is_hard_excluded("data/sync-git.token"));
        assert!(is_hard_excluded("data/desktop-nodes.json"));
        assert!(is_hard_excluded("data/desktop-agent-keys.json"));
        assert!(!is_hard_excluded("local/desktop-nodes.json"));
        assert!(is_hard_excluded("config/network.toml"));
        assert!(is_hard_excluded("network.toml"));
        assert!(is_hard_excluded(r"config\network.toml"));
        assert!(is_hard_excluded("gateway/evil.wasm"));
        assert!(is_hard_excluded("../escape.json"));
        assert!(!is_hard_excluded("gateway/router.json"));
        assert!(!is_hard_excluded("local/profiles/global.json"));
        assert!(!is_hard_excluded("local/skills-manifest.json"));
        assert!(!is_hard_excluded("local/skills/my-skill/SKILL.md"));
        assert!(!is_hard_excluded("local/skills/my-skill/assets/icon.png"));
        assert!(is_hard_excluded("local/skills/../escape.md"));
        assert!(is_hard_excluded("local/skills/my-skill/evil.wasm"));
        assert!(!is_hard_excluded("secrets/secrets.enc.json"));

        let a = canonical_json_bytes(&json!({"b": 1, "a": {"d": 2, "c": 3}}));
        let b = canonical_json_bytes(&json!({"a": {"c": 3, "d": 2}, "b": 1}));
        assert_eq!(a, b);
        assert!(a.ends_with(b"\n"));
        assert!(!a.contains(&b'\r'));

        assert_eq!(strip_prefix_dir("/Users/张三/app", "/Users/ab", true), None);
        assert_eq!(
            strip_prefix_dir("/Users/张三/app", "/Users/张三", false),
            Some("app")
        );
    }
}
