use serde_json::Value;

use super::SyncError;
pub use crate::crypto::sha256_hex;
use crate::dirs::Dirs;

const LOGICAL_PREFIXES: [&str; 3] = ["$HOME", "$ZENPIE_HOME", "$REPO_ROOT"];
const PATH_KEYS: [&str; 9] = [
    "path",
    "root",
    "dir",
    "workspace",
    "local_path",
    "project_path",
    "paths",
    "extra_roots",
    "cwd",
];
const WIN_RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];
const FORBIDDEN_EXACT: [&str; 21] = [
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
const FORBIDDEN_PREFIXES: [&str; 8] = [
    "data/plugins/",
    "data/update/",
    "data/agent-snapshots/",
    ".rollback/",
    "state/",
    "cache/",
    "logs/",
    "run/",
];
const FORBIDDEN_EXTS: [&str; 7] = [".wasm", ".dylib", ".so", ".dll", ".exe", ".key", ".token"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathContext {
    pub home: String,
    pub zenpie_home: String,
    pub repo_root: Option<String>,
    pub is_windows: bool,
}

impl PathContext {
    pub fn current(dirs: &Dirs, repo_root: Option<String>) -> Self {
        let to_clean = |p: &std::path::Path| {
            crate::strip_verbatim_prefix(p)
                .to_string_lossy()
                .into_owned()
        };
        Self {
            home: crate::dirs::home_dir()
                .map(|p| to_clean(&p))
                .unwrap_or_default(),
            zenpie_home: to_clean(&dirs.root_dir()),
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
    let head = (!prefix.is_empty())
        .then(|| path.get(..prefix.len()))
        .flatten()?;
    let matched = if ignore_case {
        head.eq_ignore_ascii_case(prefix)
    } else {
        head == prefix
    };
    let rest = matched.then(|| path.get(prefix.len()..)).flatten()?;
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

pub fn sanitize_path(raw: &str, ctx: &PathContext) -> Result<String, SyncError> {
    let clean = to_posix_clean(raw);
    if clean.is_empty()
        || LOGICAL_PREFIXES
            .iter()
            .any(|p| clean == *p || clean.starts_with(&format!("{p}/")))
    {
        return Ok(clean);
    }
    let ignore_case = ctx.is_windows || is_windows_drive_abs(&clean);
    let mut candidates: Vec<(&str, String)> = [
        ctx.repo_root.as_deref().map(|r| ("$REPO_ROOT", r)),
        Some(("$ZENPIE_HOME", ctx.zenpie_home.as_str())),
        Some(("$HOME", ctx.home.as_str())),
    ]
    .into_iter()
    .flatten()
    .filter_map(|(var, base)| {
        let p = to_posix_clean(base);
        (!p.is_empty()).then_some((var, p))
    })
    .collect();
    candidates.sort_by_key(|a| std::cmp::Reverse(a.1.len()));
    for (var, prefix) in candidates {
        if let Some(rest) = strip_prefix_dir(&clean, &prefix, ignore_case) {
            return Ok(if rest.is_empty() {
                var.to_string()
            } else {
                format!("{var}/{rest}")
            });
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
    let bases = [
        ("$REPO_ROOT", ctx.repo_root.as_deref().unwrap_or(&ctx.home)),
        ("$ZENPIE_HOME", ctx.zenpie_home.as_str()),
        ("$HOME", ctx.home.as_str()),
    ];
    for (var, base) in bases {
        if let Some(rest) = strip_prefix_dir(&clean, var, false) {
            let b = to_posix_clean(base);
            let expanded = if rest.is_empty() {
                b
            } else if b.is_empty() {
                rest.to_string()
            } else {
                format!("{b}/{rest}")
            };
            return Ok(if ctx.is_windows {
                expanded.replace('/', r"\")
            } else {
                expanded
            });
        }
    }
    Ok(clean)
}

pub fn sanitize_value_paths(value: &Value, ctx: &PathContext) -> Result<Value, SyncError> {
    transform_value_paths(value, ctx, true, false)
}

pub fn resolve_value_paths(value: &Value, ctx: &PathContext) -> Result<Value, SyncError> {
    transform_value_paths(value, ctx, false, false)
}

fn transform_value_paths(
    value: &Value,
    ctx: &PathContext,
    sanitize: bool,
    in_path_leaf: bool,
) -> Result<Value, SyncError> {
    match value {
        Value::String(s) if in_path_leaf => Ok(Value::String(if sanitize {
            sanitize_path(s, ctx)?
        } else {
            resolve_path(s, ctx)?
        })),
        Value::Object(map) if !in_path_leaf => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                out.insert(
                    k.clone(),
                    transform_value_paths(v, ctx, sanitize, PATH_KEYS.contains(&k.as_str()))?,
                );
            }
            Ok(Value::Object(out))
        }
        Value::Array(arr) => arr
            .iter()
            .map(|item| transform_value_paths(item, ctx, sanitize, in_path_leaf))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        other => Ok(other.clone()),
    }
}

pub fn is_safe_sync_segment(seg: &str) -> bool {
    let stem = seg.split('.').next().unwrap_or(seg);
    !seg.is_empty()
        && seg != "."
        && seg != ".."
        && !seg.eq_ignore_ascii_case(".git")
        && !seg.contains(':')
        && !seg.ends_with('.')
        && !seg.ends_with(' ')
        && !seg.chars().any(char::is_control)
        && !WIN_RESERVED.iter().any(|r| stem.eq_ignore_ascii_case(r))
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
    FORBIDDEN_EXACT.contains(&lower.as_str())
        || FORBIDDEN_PREFIXES.iter().any(|p| lower.starts_with(p))
        || FORBIDDEN_EXTS.iter().any(|e| lower.ends_with(e))
        || lower.contains("admin-key")
        || lower.contains("admin_key")
        || lower.contains("trust-ledger")
}

pub fn normalize_lf(text: &str) -> Vec<u8> {
    let mut s = if text.contains('\r') {
        text.replace("\r\n", "\n").replace('\r', "\n")
    } else {
        text.to_string()
    };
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
