use std::env;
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

fn node_bin() -> Outcome<PathBuf> {
    let path = zenpie_x::process::augment_unix_path_env_for_current_user()
        .or_else(|| env::var_os("PATH"))
        .unwrap_or_default();
    // 从图形界面启动时，可能没有交互式 shell 在 PATH 中加入的 fnm 临时目录。
    let defaults = zenpie_x::dirs::home_dir().into_iter().flat_map(|home| {
        [
            home.join(".local/share/fnm/aliases/default/bin"),
            home.join("Library/Application Support/fnm/aliases/default/bin"),
        ]
    });
    env::split_paths(&path)
        .chain(defaults)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(format!("node{}", env::consts::EXE_SUFFIX)))
        .filter(|path| executable(path))
        .find_map(|path| path.canonicalize().ok())
        .ok_or("nodeMissing")
}

pub(super) struct Plan {
    command: Command,
    grant: Grant,
    digest: String,
    port: u16,
}

fn check_package(dir: &Path, candidate: &Candidate) -> Outcome<()> {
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

fn session_command(dir: &Path, grant: &Grant) -> Outcome<Command> {
    let entry = dir.join("assets/sessions.cjs");
    if !entry.is_file() {
        return Err("pluginChanged");
    }
    let mut command = Command::new(node_bin()?);
    command
        .arg("--no-addons")
        .arg(entry)
        .arg("--sources")
        .arg(grant.sources.join(","));
    Ok(command)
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
        let mut command = match kind {
            Kind::Browser => {
                if !bridge_installed(&binary) {
                    return Err("bridgeMissing");
                }
                Command::new(binary)
            }
            Kind::Sessions => session_command(&dir, &grant)?,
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
        // 不传管理密钥、代理、NODE_OPTIONS 或网关的其余环境变量。
        for key in [
            "HOME",
            "USERPROFILE",
            "SystemRoot",
            "WINDIR",
            "TMPDIR",
            "TEMP",
            "TMP",
            "LANG",
        ] {
            if let Some(value) = env::var_os(key) {
                command.env(key, value);
            }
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

fn save_initial_key(s: &Shared, kind: Kind, secret: &str) -> Outcome<()> {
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
