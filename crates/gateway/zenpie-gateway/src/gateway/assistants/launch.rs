use std::env;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use zenpie_core::config::NewPoolKey;
use zenpie_host::Candidate;
use zenpie_x::crypto::{hex_lower, random_bytes, sha256_hex};
use zenpie_x::json::json;

use super::{Grant, Kind, Outcome, Running, Shared, pairing};

const BASE_ENV_KEYS: &[&str] = &[
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "XDG_DATA_HOME",
    "XDG_CONFIG_HOME",
    "SystemRoot",
    "WINDIR",
    "TMPDIR",
    "TEMP",
    "TMP",
    "LANG",
];

const SHIM_ENV_KEYS: &[&str] = &[
    "VOLTA_HOME",
    "ASDF_DIR",
    "ASDF_DATA_DIR",
    "MISE_DATA_DIR",
    "MISE_CONFIG_DIR",
    "MISE_CACHE_DIR",
    "NODENV_ROOT",
];

pub(super) fn bridge_path(s: &Shared) -> PathBuf {
    s.dirs
        .bin_dir()
        .join(format!("zenpie-browser-bridge{}", env::consts::EXE_SUFFIX))
}

fn executable(path: &Path) -> bool {
    let Ok(meta) = path.metadata() else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    meta.is_file()
}

pub(super) fn bridge_installed(binary: &Path) -> bool {
    !binary.is_symlink() && binary.parent().is_some_and(|p| !p.is_symlink()) && executable(binary)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ResolvedNode {
    pub(super) program: PathBuf,
    pub(super) is_shim: bool,
}

fn starts_with_shebang(path: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut magic = [0_u8; 2];
    file.read_exact(&mut magic).is_ok() && magic == *b"#!"
}

fn looks_like_shim_dir(path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    let has_shims_component = parent.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("shims"))
    });
    if has_shims_component {
        return true;
    }
    let parent_is_bin = parent
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("bin"));
    let grandparent_is_volta = parent
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case(".volta") || s.eq_ignore_ascii_case("volta"));
    parent_is_bin && grandparent_is_volta
}

pub(super) fn resolve_node_candidate(path: &Path) -> Option<ResolvedNode> {
    if !executable(path) {
        return None;
    }
    let canonical = zenpie_x::canonicalize_clean(path).ok()?;
    let target_is_node = canonical
        .file_stem()
        .and_then(|s| s.to_str())
        .is_some_and(|stem| {
            stem.eq_ignore_ascii_case("node") || stem.eq_ignore_ascii_case("nodejs")
        });
    // Volta multicall 符号链接、asdf/mise 等脚本或 shim 目录必须保留原始 argv[0]，
    // 否则规范化为 volta-shim/mise 后无法分派到 node。
    let is_shim = !target_is_node || starts_with_shebang(&canonical) || looks_like_shim_dir(path);
    let program = if is_shim {
        zenpie_x::strip_verbatim_prefix(path)
    } else {
        canonical
    };
    Some(ResolvedNode { program, is_shim })
}

fn default_node_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    // 从图形界面启动时，可能没有交互式 shell 在 PATH 中加入的 fnm / Node 默认目录。
    if let Some(home) = zenpie_x::dirs::home_dir() {
        dirs.push(home.join(".local/share/fnm/aliases/default/bin"));
        dirs.push(home.join("Library/Application Support/fnm/aliases/default/bin"));
    }
    #[cfg(windows)]
    {
        if let Some(appdata) = env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            dirs.push(
                PathBuf::from(appdata)
                    .join("fnm")
                    .join("aliases")
                    .join("default"),
            );
        }
        if let Some(program_files) = env::var_os("ProgramFiles").filter(|v| !v.is_empty()) {
            dirs.push(PathBuf::from(program_files).join("nodejs"));
        }
    }
    dirs
}

fn effective_path_env() -> Option<OsString> {
    zenpie_x::process::augment_unix_path_env_for_current_user()
        .or_else(|| env::var_os("PATH"))
        .filter(|v| !v.is_empty())
}

pub(super) fn find_node_in_dirs(dirs: impl IntoIterator<Item = PathBuf>) -> Outcome<ResolvedNode> {
    dirs.into_iter()
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(format!("node{}", env::consts::EXE_SUFFIX)))
        .find_map(|path| resolve_node_candidate(&path))
        .ok_or("nodeMissing")
}

fn node_bin(path_env: Option<&OsStr>) -> Outcome<ResolvedNode> {
    let from_path = path_env.map(env::split_paths).into_iter().flatten();
    find_node_in_dirs(from_path.chain(default_node_dirs()))
}

pub(super) fn collect_child_env(
    is_shim: bool,
    shim_path: Option<&OsStr>,
    mut get_env: impl FnMut(&str) -> Option<OsString>,
) -> Vec<(&'static str, OsString)> {
    let mut vars = Vec::new();
    for &key in BASE_ENV_KEYS {
        if let Some(value) = get_env(key) {
            vars.push((key, value));
        }
    }
    if is_shim {
        if let Some(path) = shim_path.filter(|v| !v.is_empty()) {
            vars.push(("PATH", path.to_os_string()));
        }
        for &key in SHIM_ENV_KEYS {
            if let Some(value) = get_env(key) {
                vars.push((key, value));
            }
        }
    }
    vars
}

pub(super) struct Plan {
    command: Command,
    grant: Grant,
    digest: String,
    port: u16,
}

pub(super) fn check_package(dir: &Path, candidate: &Candidate) -> Outcome<()> {
    // 确认时的摘要覆盖 plugin.toml、Wasm 及所有配套资源。启动前重新遍历，禁止替换和链接。
    if dir.is_symlink()
        || zenpie_host::digest_dir(dir, &candidate.manifest)
            .ok()
            .as_ref()
            != Some(&candidate.sha256)
    {
        return Err("pluginChanged");
    }
    Ok(())
}

fn session_command(
    dir: &Path,
    grant: &Grant,
    path_env: Option<&OsStr>,
) -> Outcome<(Command, bool)> {
    let entry = dir.join("assets/sessions.cjs");
    if !entry.is_file() {
        return Err("pluginChanged");
    }
    let node = node_bin(path_env)?;
    let mut command = Command::new(&node.program);
    command
        .arg("--no-addons")
        .arg(entry)
        .arg("--sources")
        .arg(grant.sources.join(","));
    Ok((command, node.is_shim))
}

pub(super) async fn prepare(
    s: &Shared,
    kind: Kind,
    grant: Grant,
    dir: PathBuf,
    candidate: Candidate,
) -> Outcome<Plan> {
    let port = kind.port(&s.config())?;
    let binary = bridge_path(s);
    tokio::task::spawn_blocking(move || {
        check_package(&dir, &candidate)?;
        let path_env = effective_path_env();
        let (mut command, is_shim) = match kind {
            Kind::Browser => {
                if !bridge_installed(&binary) {
                    return Err("bridgeMissing");
                }
                (Command::new(binary), false)
            }
            Kind::Sessions => session_command(&dir, &grant, path_env.as_deref())?,
        };
        zenpie_x::process::configure_tokio_no_window(&mut command);
        command
            .arg("--managed")
            .arg("--port")
            .arg(port.to_string())
            .current_dir(&dir)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        // 不传管理密钥、代理、NODE_OPTIONS 或网关的其余环境变量；
        // 仅在命中 Volta/asdf/mise 等版本管理器 shim 时补充最小运行定位变量。
        for (key, value) in collect_child_env(is_shim, path_env.as_deref(), |k| env::var_os(k)) {
            command.env(key, value);
        }
        Ok(Plan {
            command,
            grant,
            port,
            digest: candidate.sha256,
        })
    })
    .await
    .map_err(|_| "launchFailed")?
}

pub(super) fn save_initial_key(s: &Shared, kind: Kind, secret: &str) -> Outcome<()> {
    // 只在监听成功后初始化空池。与手工配对并发时也不修改、覆盖或新增第二把密钥。
    let mut edit = s.begin_config_edit("keypool.changed");
    if edit
        .config
        .keypools
        .get(kind.plugin())
        .and_then(|p| p.get(kind.pool()))
        .is_some_and(|p| !p.keys.is_empty())
    {
        return Err("pairConflict");
    }
    edit.config
        .add_pool_key(
            &s.key,
            kind.plugin(),
            kind.pool(),
            NewPoolKey {
                label: "ZenPie Desktop",
                secret,
                weight: 1,
                priority: 0,
            },
        )
        .map_err(|_| "pairConflict")?;
    edit.commit().map_err(|_| "pairConflict")?;
    s.rebuild_keypools().map_err(|_| "pairConflict")?;
    s.emit(
        "keypool.changed",
        json!({"plugin":kind.plugin(),"pool":kind.pool()}),
    );
    Ok(())
}

pub(super) async fn start(s: &Arc<Shared>, kind: Kind, mut plan: Plan) -> Outcome<Running> {
    let existing = pairing(s, kind)?;
    let needs_key = existing.is_none();
    let key = match existing {
        Some(value) => value,
        None => {
            let mut bytes = [0_u8; 32];
            random_bytes(&mut bytes).map_err(|_| "pairConflict")?;
            hex_lower(&bytes)
        }
    };
    let _ = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, plan.port))
        .await
        .map_err(|_| "portBusy")?;
    let mut child = plan.command.spawn().map_err(|_| "launchFailed")?;
    // 不将配对码放入命令行或环境。保留写端，网关崩溃时助手能观察到 EOF。
    let ready = async {
        let stdin = child.stdin.as_mut().ok_or("launchFailed")?;
        stdin
            .write_all(format!("{key}\n").as_bytes())
            .await
            .map_err(|_| "launchFailed")?;
        let mut stdout = child.stdout.take().ok_or("launchFailed")?;
        const READY: &[u8] = b"ZENPIE_READY_V1\n";
        let mut line = [0; READY.len()];
        stdout
            .read_exact(&mut line)
            .await
            .map_err(|_| "launchFailed")?;
        if kind == Kind::Sessions && &line == b"ZENPIE_NODE_OLD\n" {
            return Err("nodeUnsupported");
        }
        if line != READY {
            return Err("launchFailed");
        }
        Ok(())
    };
    tokio::time::timeout(Duration::from_secs(6), ready)
        .await
        .map_err(|_| "launchFailed")??;
    if needs_key {
        let s = Arc::clone(s);
        let secret = key.clone();
        tokio::task::spawn_blocking(move || save_initial_key(&s, kind, &secret))
            .await
            .map_err(|_| "pairConflict")??;
    }
    Ok(Running {
        child,
        grant: plan.grant,
        digest: plan.digest,
        port: plan.port,
        pairing_hash: sha256_hex(key.as_bytes()),
    })
}
