pub(crate) mod agent;
pub(crate) mod args;
pub(crate) mod keys;
mod plugins_mcp;
pub(crate) mod serve_ota;

use std::fmt;
use std::path::PathBuf;
use std::process::ExitCode;

use serde::Serialize;

pub(crate) use serve_ota::drain_daemon_for_manifest;

#[derive(Debug)]
pub(crate) enum Command {
    Version {
        json: bool,
    },
    Serve {
        inference_addr: std::net::SocketAddr,
        admin_addr: std::net::SocketAddr,
        headless: bool,
        zone: Option<String>,
        env: Option<String>,
        dev_allow_private_network: bool,
        allow_stdio_mcp: bool,
    },
    Stop,
    Status,
    Mcp {
        profile: Option<String>,
        api_key: Option<String>,
    },
    Key {
        command: keys::KeyCommand,
    },
    AdminHeader {
        command: AdminHeaderCommand,
    },
    Plugins {
        command: PluginsCommand,
    },
    Peers {
        command: PeersCommand,
    },
    Sync {
        command: SyncCommand,
    },
    Update {
        command: UpdateCommand,
    },
    SafeMode {
        state_dir: PathBuf,
        command: SafeModeCommand,
    },
    Agent {
        command: agent::AgentCommand,
    },
}

#[derive(Debug)]
pub(crate) enum SyncCommand {
    Init {
        remote_url: Option<String>,
        url: Option<String>,
        owner: Option<String>,
        repo: Option<String>,
        branch: String,
        token: Option<String>,
        enable_secrets: bool,
        sync_key: Option<String>,
        device_name: Option<String>,
    },
    Test,
    Status,
    Fetch,
    Pull {
        apply: bool,
    },
    Push {
        message: Option<String>,
    },
    Resolve {
        path: String,
        keep_local: bool,
        accept_remote: bool,
    },
}

#[derive(Debug)]
pub(crate) enum AdminHeaderCommand {
    List,
    Add { label: String },
    Remove { id: String },
    Rotate { id: String },
}

#[derive(Debug)]
pub(crate) enum PluginsCommand {
    List {
        plugins_dir: Option<PathBuf>,
        ledger: Option<PathBuf>,
        active: Option<Vec<String>>,
        headless: bool,
        json: bool,
    },
    Confirm {
        id: String,
        sha256: String,
    },
    Enable {
        id: String,
    },
    Disable {
        id: String,
    },
    Reload {
        id: String,
    },
    Sources {
        command: SourcesCommand,
    },
    Discover {
        source: Option<String>,
        new: bool,
    },
    CheckUpdates,
    Install {
        id: Option<String>,
        dev: Option<PathBuf>,
        source: Option<String>,
        sha256: Option<String>,
    },
    Remove {
        id: String,
    },
    Update {
        id: Option<String>,
        sha256: Option<String>,
        yes_unchanged_perms: bool,
    },
    Rollback {
        id: String,
    },
    Pin {
        id: String,
    },
    Unpin {
        id: String,
    },
    Switch {
        id: String,
    },
    Pack {
        dir: PathBuf,
        output: Option<PathBuf>,
    },
}

#[derive(Debug)]
pub(crate) enum SourcesCommand {
    List,
    Add {
        id: String,
        repository: String,
        index_url: Option<String>,
    },
    Remove {
        id: String,
    },
}

#[derive(Debug)]
pub(crate) enum PeersCommand {
    List,
    Add {
        id: String,
        inference_url: String,
        api_key: String,
        name: Option<String>,
        zone: Option<String>,
        env: Option<String>,
        admin_url: Option<String>,
        proxy: Option<String>,
        allow_insecure_http: bool,
    },
    Remove {
        id: String,
    },
    Probe {
        id: String,
    },
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum CliUpdateChannel {
    Stable,
    Prerelease,
}

impl From<CliUpdateChannel> for zenpie_x::ota::UpdateChannel {
    fn from(value: CliUpdateChannel) -> Self {
        match value {
            CliUpdateChannel::Stable => Self::Stable,
            CliUpdateChannel::Prerelease => Self::Prerelease,
        }
    }
}

#[derive(Debug)]
pub(crate) enum UpdateCommand {
    Check {
        json: bool,
        channel: Option<CliUpdateChannel>,
        prerelease: bool,
        api_base: Option<String>,
        download_base: Option<String>,
    },
    Apply {
        yes: bool,
        no_relaunch: bool,
        channel: Option<CliUpdateChannel>,
        prerelease: bool,
        api_base: Option<String>,
        download_base: Option<String>,
    },
    Auto {
        on: bool,
        off: bool,
        json: bool,
    },
}

#[derive(Debug)]
pub(crate) enum SafeModeCommand {
    Status { json: bool },
    Clear,
    Release { plugin_id: String },
}

#[derive(Debug, Serialize)]
struct VersionInfo {
    name: &'static str,
    version: &'static str,
    stage: &'static str,
}

#[derive(Debug)]
pub(super) enum IpcError {
    Unavailable(String),
    Remote(String),
}

impl fmt::Display for IpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable(msg) | Self::Remote(msg) => f.write_str(msg),
        }
    }
}

pub(super) fn fail(msg: impl fmt::Display) -> ExitCode {
    eprintln!("zenpie: {msg}");
    ExitCode::FAILURE
}

pub(super) fn print_json<T: Serialize>(value: &T) -> ExitCode {
    match zenpie_x::json::to_string_pretty(value) {
        Ok(s) => {
            println!("{s}");
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

pub(super) fn dirs(home: Option<&PathBuf>) -> Result<zenpie_x::dirs::Dirs, String> {
    match home {
        Some(h) => Ok(zenpie_x::dirs::Dirs::under(h)),
        None => zenpie_x::dirs::Dirs::resolve(None).map_err(|e| e.to_string()),
    }
}

pub(crate) mod process_memory {
    use mimalloc::sys::{
        mi_option_arena_purge_mult, mi_option_purge_decommits, mi_option_purge_delay,
    };

    pub(crate) fn configure_allocator() {
        mimalloc::option_set(mi_option_purge_decommits, 1);
        mimalloc::option_set(mi_option_purge_delay, 50);
        mimalloc::option_set(mi_option_arena_purge_mult, 2);
    }

    pub(crate) fn collect_allocator_force(force: bool) {
        mimalloc::collect(force);
    }

    fn collect_allocator() {
        collect_allocator_force(true);
    }

    pub(super) fn register_gateway_hooks() {
        zenpie_gateway::gateway::register_allocator_collect_hook(collect_allocator);
    }
}

const DEFAULT_MIN_WORKER_THREADS: usize = 2;
const DEFAULT_MAX_WORKER_THREADS: usize = 4;
const WORKER_THREAD_STACK_SIZE: usize = 2 * 1024 * 1024;
const MAX_BLOCKING_THREADS: usize = 8;

fn resolve_worker_threads(env_override: Option<&str>, available_parallelism: usize) -> usize {
    env_override
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or_else(|| {
            available_parallelism.clamp(DEFAULT_MIN_WORKER_THREADS, DEFAULT_MAX_WORKER_THREADS)
        })
}

pub(super) fn runtime() -> tokio::runtime::Runtime {
    let available = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(DEFAULT_MIN_WORKER_THREADS);
    let workers = resolve_worker_threads(
        std::env::var("ZENPIE_WORKER_THREADS").ok().as_deref(),
        available,
    );
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .thread_stack_size(WORKER_THREAD_STACK_SIZE)
        .max_blocking_threads(MAX_BLOCKING_THREADS)
        .enable_all()
        .build()
        .unwrap_or_else(|e| panic!("无法创建 tokio 运行时：{e}"))
}

pub(super) fn cli_runtime() -> &'static tokio::runtime::Runtime {
    static RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap_or_else(|e| panic!("无法创建 tokio 运行时：{e}"))
    })
}

pub(super) fn try_ipc(
    home: Option<&PathBuf>,
    request: serde_json::Value,
) -> Result<serde_json::Value, IpcError> {
    let d = dirs(home).map_err(IpcError::Remote)?;
    let endpoint = zenpie_x::ipc::Endpoint::for_runtime(&d.runtime);
    let raw = cli_runtime()
        .block_on(zenpie_x::ipc::call(
            &endpoint,
            &zenpie_x::json::to_vec(&request).unwrap_or_default(),
        ))
        .map_err(|e| {
            IpcError::Unavailable(format!(
                "无法连接运行中的本地服务（{}）：{e}",
                endpoint.display()
            ))
        })?;
    let mut v: serde_json::Value =
        zenpie_x::json::from_slice(&raw).map_err(|e| IpcError::Remote(e.to_string()))?;
    match zenpie_x::ipc::take_envelope_response(&mut v) {
        Some(Ok(ok)) => Ok(ok),
        Some(Err(msg)) => Err(IpcError::Remote(msg)),
        None => Err(IpcError::Remote("IPC 响应格式错误".into())),
    }
}

pub(super) fn ipc(
    home: Option<&PathBuf>,
    request: serde_json::Value,
) -> Result<serde_json::Value, String> {
    try_ipc(home, request).map_err(|e| e.to_string())
}

pub(super) fn ipc_print(home: Option<&PathBuf>, request: serde_json::Value) -> ExitCode {
    match ipc(home, request) {
        Ok(serde_json::Value::String(s)) => {
            println!("{s}");
            ExitCode::SUCCESS
        }
        Ok(v) => print_json(&v),
        Err(e) => fail(e),
    }
}

pub(crate) fn run_command(home: Option<&PathBuf>, command: Command) -> ExitCode {
    match command {
        Command::Version { json } => {
            let info = VersionInfo {
                name: "zenpie",
                version: env!("CARGO_PKG_VERSION"),
                stage: "m2",
            };
            if json {
                print_json(&info)
            } else {
                println!("{} {}", info.name, info.version);
                ExitCode::SUCCESS
            }
        }
        Command::Serve {
            inference_addr,
            admin_addr,
            headless,
            zone,
            env,
            dev_allow_private_network,
            allow_stdio_mcp,
        } => {
            if !headless {
                crate::apply_standard_unix_path_env();
            }
            process_memory::register_gateway_hooks();
            serve_ota::serve(
                home,
                inference_addr,
                admin_addr,
                serve_ota::ServeFlags {
                    headless,
                    dev_allow_private_network,
                    allow_stdio_mcp,
                },
                zone,
                env,
            )
        }
        Command::Stop => ipc_print(home, serde_json::json!({"cmd": "stop"})),
        Command::Status => ipc_print(home, serde_json::json!({"cmd": "status"})),
        Command::Mcp { profile, api_key } => plugins_mcp::mcp_stdio(home, profile, api_key),
        Command::Key { command } => keys::run_key_command(home, command),
        Command::AdminHeader { command } => ipc_print(
            home,
            match command {
                AdminHeaderCommand::List => serde_json::json!({"cmd": "admin-key.list"}),
                AdminHeaderCommand::Add { label } => {
                    serde_json::json!({"cmd": "admin-key.add", "label": label})
                }
                AdminHeaderCommand::Remove { id } => {
                    serde_json::json!({"cmd": "admin-key.remove", "id": id})
                }
                AdminHeaderCommand::Rotate { id } => {
                    serde_json::json!({"cmd": "admin-key.rotate", "id": id})
                }
            },
        ),
        Command::Plugins { command } => run_plugins_command(home, command),
        Command::Peers { command } => run_peers_command(home, command),
        Command::Sync { command } => run_sync_command(home, command),
        Command::Update { command } => serve_ota::update_cli(home, command),
        Command::SafeMode { state_dir, command } => plugins_mcp::safe_mode(state_dir, command),
        Command::Agent { command } => agent::run_agent_command(home, command),
    }
}

fn run_plugins_command(home: Option<&PathBuf>, command: PluginsCommand) -> ExitCode {
    match command {
        PluginsCommand::List {
            plugins_dir: Some(plugins_dir),
            ledger,
            active,
            headless,
            json,
        } => plugins_mcp::plugins_list(plugins_dir, ledger, active, headless, json),
        PluginsCommand::List {
            plugins_dir: None, ..
        } => ipc_print(home, serde_json::json!({"cmd": "plugins.list"})),
        PluginsCommand::Confirm { id, sha256 } => ipc_print(
            home,
            serde_json::json!({"cmd": "plugins.confirm", "id": id, "sha256": sha256}),
        ),
        PluginsCommand::Enable { id } => ipc_id(home, "plugins.enable", id),
        PluginsCommand::Disable { id } => ipc_id(home, "plugins.disable", id),
        PluginsCommand::Reload { id } => ipc_id(home, "plugins.reload", id),
        PluginsCommand::Sources { command } => ipc_print(
            home,
            match command {
                SourcesCommand::List => serde_json::json!({"cmd": "sources.list"}),
                SourcesCommand::Add {
                    id,
                    repository,
                    index_url,
                } => serde_json::json!({
                    "cmd": "sources.add",
                    "id": id,
                    "repository": repository,
                    "index_url": index_url,
                }),
                SourcesCommand::Remove { id } => {
                    serde_json::json!({"cmd": "sources.remove", "id": id})
                }
            },
        ),
        PluginsCommand::Discover { source, new } => match ipc(
            home,
            serde_json::json!({"cmd": "plugins.discover", "source": source, "mark_seen": new}),
        ) {
            Ok(mut v) if new => {
                if let Some(list) = v.get_mut("plugins").and_then(|p| p.as_array_mut()) {
                    list.retain(|p| {
                        p.get("new_in_registry") == Some(&serde_json::Value::Bool(true))
                    });
                }
                print_json(&v)
            }
            Ok(v) => print_json(&v),
            Err(e) => fail(e),
        },
        PluginsCommand::CheckUpdates => {
            ipc_print(home, serde_json::json!({"cmd": "plugins.check-updates"}))
        }
        PluginsCommand::Install {
            dev: Some(dir),
            sha256,
            ..
        } => plugins_mcp::preview_dev_then_apply(home, &dir, sha256.as_deref()),
        PluginsCommand::Install {
            id: Some(id),
            source,
            sha256,
            ..
        } => plugins_mcp::preview_then_apply(home, &id, source.as_deref(), sha256.as_deref()),
        PluginsCommand::Install { .. } => fail("需要插件 id 或 --dev <dir>"),
        PluginsCommand::Remove { id } => ipc_id(home, "plugins.remove", id),
        PluginsCommand::Update {
            yes_unchanged_perms: true,
            ..
        } => ipc_print(home, serde_json::json!({"cmd": "plugins.update-unchanged"})),
        PluginsCommand::Update { id: None, .. } => {
            fail("请提供插件 id，或传入 --yes-unchanged-perms 一键更新常规插件")
        }
        PluginsCommand::Update {
            id: Some(id),
            sha256,
            ..
        } => plugins_mcp::preview_then_apply(home, &id, None, sha256.as_deref()),
        PluginsCommand::Rollback { id } => ipc_id(home, "plugins.rollback", id),
        PluginsCommand::Pin { id } => ipc_id(home, "plugins.pin", id),
        PluginsCommand::Unpin { id } => ipc_id(home, "plugins.unpin", id),
        PluginsCommand::Switch { id } => ipc_id(home, "plugins.switch", id),
        PluginsCommand::Pack { dir, output } => plugins_mcp::pack(&dir, output),
    }
}

fn ipc_id(home: Option<&PathBuf>, cmd: &str, id: String) -> ExitCode {
    ipc_print(home, serde_json::json!({"cmd": cmd, "id": id}))
}

fn run_peers_command(home: Option<&PathBuf>, command: PeersCommand) -> ExitCode {
    ipc_print(
        home,
        match command {
            PeersCommand::List => serde_json::json!({"cmd": "peers.list"}),
            PeersCommand::Add {
                id,
                inference_url,
                api_key,
                name,
                zone,
                env,
                admin_url,
                proxy,
                allow_insecure_http,
            } => serde_json::json!({
                "cmd": "peers.add",
                "peer": {
                    "id": id,
                    "name": name.unwrap_or_default(),
                    "zone": zone.map(|z| zenpie_api::NetworkZone::parse_lossy(&z)),
                    "env": env,
                    "inference_url": inference_url,
                    "admin_url": admin_url,
                    "api_key": api_key,
                    "proxy": proxy,
                    "allow_insecure_http": allow_insecure_http,
                    "enabled": true,
                }
            }),
            PeersCommand::Remove { id } => serde_json::json!({"cmd": "peers.remove", "id": id}),
            PeersCommand::Probe { id } => serde_json::json!({"cmd": "peers.probe", "id": id}),
        },
    )
}

fn run_sync_command(home: Option<&PathBuf>, command: SyncCommand) -> ExitCode {
    match command {
        SyncCommand::Init {
            remote_url,
            url,
            owner,
            repo,
            branch,
            token,
            enable_secrets,
            sync_key,
            device_name,
        } => {
            let eff_url = url.or(remote_url).unwrap_or_default().trim().to_string();
            let eff_owner = owner.unwrap_or_default().trim().to_string();
            let eff_repo = repo.unwrap_or_default().trim().to_string();
            if eff_url.is_empty() && (eff_owner.is_empty() || eff_repo.is_empty()) {
                return fail("请提供目标仓库（位置参数 / --url，或同时传入 --owner 与 --repo）");
            }
            let remote_url = if eff_url.is_empty() {
                format!("{eff_owner}/{eff_repo}")
            } else {
                eff_url
            };
            let generate = enable_secrets && sync_key.is_none();
            let cfg = zenpie_api::SyncConfigDto {
                enabled: true,
                remote_url,
                branch,
                device_name: device_name.unwrap_or_default(),
                sync_secrets: enable_secrets,
                sync_key_phrase: sync_key,
                generate_sync_key: generate,
                git_token: token,
                ..zenpie_api::SyncConfigDto::default()
            };
            ipc_print(
                home,
                serde_json::json!({"cmd": "sync.config", "config": cfg}),
            )
        }
        SyncCommand::Test => ipc_print(home, serde_json::json!({"cmd": "sync.test"})),
        SyncCommand::Status => ipc_print(home, serde_json::json!({"cmd": "sync.status"})),
        SyncCommand::Fetch => ipc_print(home, serde_json::json!({"cmd": "sync.fetch"})),
        SyncCommand::Pull { apply } => ipc_print(
            home,
            serde_json::json!({"cmd": "sync.pull", "apply": apply}),
        ),
        SyncCommand::Push { message } => ipc_print(
            home,
            serde_json::json!({"cmd": "sync.push", "message": message}),
        ),
        SyncCommand::Resolve {
            path,
            keep_local,
            accept_remote,
        } => {
            let choice = if keep_local {
                "keep_local"
            } else if accept_remote {
                "accept_remote"
            } else {
                return fail("必须显式指定 --keep-local 或 --accept-remote");
            };
            ipc_print(
                home,
                serde_json::json!({"cmd": "sync.resolve", "path": path, "choice": choice}),
            )
        }
    }
}
