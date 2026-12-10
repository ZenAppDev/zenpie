//! `zenpie` CLI / 无头网关命令实现（01-architecture.md §2.1）。
//!
//! - `serve`：AI 接口（3625）+ 管理接口（3626）+ 本机 IPC；首次空库启动自动生成 `0600` 主密钥与初始配对码；
//! - `key`：管理密钥、AI 调用密钥与桌面端远程服务器连接配对码（运行期走 IPC，未运行自动回退离线配置）；
//! - `stop`、`status`、`plugins`、`peers`、`sync`：经本机 IPC 委托运行中的 `zenpie serve`；
//! - `safe-mode status|clear|release`：Stage 7 修复入口，直接读写状态目录。

pub(crate) mod keys;
mod plugins_mcp;
mod serve_ota;

use std::fmt;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::Subcommand;
use serde::Serialize;

pub(crate) use serve_ota::drain_daemon_for_manifest;

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// 打印版本信息；`--json` 输出机器可读结果。
    Version {
        /// 以 JSON 输出，便于脚本与桌面端解析。
        #[arg(long)]
        json: bool,
    },
    /// 启动网关：AI 接口 + 管理接口 + 本机 IPC。
    Serve {
        /// AI 接口监听地址。
        #[arg(long, default_value = "127.0.0.1:3625")]
        inference_addr: std::net::SocketAddr,
        /// 管理接口监听地址。
        #[arg(long, default_value = "127.0.0.1:3626")]
        admin_addr: std::net::SocketAddr,
        /// 远端无头策略：拒绝 `rust-dylib` 原生插件；若未设置 `ZENPIE_MASTER_KEY` 且尚无密钥文件，自动生成 `0600` 主密钥。
        #[arg(long)]
        headless: bool,
        /// 本节点网络范围（`local` / `intranet` / `external`）。
        #[arg(long, env = "ZENPIE_ZONE")]
        zone: Option<String>,
        /// 本节点环境标签（如 `公司` / `家里` / `远端云`）。
        #[arg(long, env = "ZENPIE_ENV")]
        env: Option<String>,
        /// 允许插件访问本机回环 / 私有地址与明文 HTTP（仅开发调试）。
        #[arg(long, hide = true)]
        dev_allow_private_network: bool,
    },
    /// 让运行中的网关等待当前请求完成后退出。
    Stop,
    /// 查看运行中网关的状态。
    Status,
    /// 将本机 stdio JSON-RPC 2.0 桥接到运行中网关的 `/mcp` 端点（供不支持远程 HTTP 的 MCP 客户端使用）。
    Mcp {
        /// 绑定的 Agent profile 名称（用于按 Agent 过滤可见工具目录）。
        #[arg(long)]
        profile: Option<String>,
        /// 指定 AI 调用密钥（缺省时经本机 IPC 签发临时密钥并在退出时自动吊销）。
        #[arg(long, env = "ZENPIE_API_KEY")]
        api_key: Option<String>,
    },
    /// 管理密钥、AI 调用密钥与桌面端远程服务器连接配对码。
    Key {
        #[command(subcommand)]
        command: keys::KeyCommand,
    },
    /// 兼容旧脚本的管理密钥命令（请改用 `zenpie key`）。
    #[command(hide = true)]
    AdminHeader {
        #[command(subcommand)]
        command: AdminHeaderCommand,
    },
    /// 插件管理。
    Plugins {
        #[command(subcommand)]
        command: PluginsCommand,
    },
    /// 远程服务器连接管理。
    Peers {
        #[command(subcommand)]
        command: PeersCommand,
    },
    /// 基于私有 Git 仓库的多设备配置安全同步（13-cross-device-sync.md）。
    Sync {
        #[command(subcommand)]
        command: SyncCommand,
    },
    /// `zenpie` 单二进制 OTA 自更新（04-cicd-ota.md §5.6）。
    Update {
        #[command(subcommand)]
        command: UpdateCommand,
    },
    /// 安全模式与异常停用插件恢复（Stage 7）。
    SafeMode {
        /// 状态目录。
        #[arg(long, env = "ZENPIE_STATE_DIR")]
        state_dir: PathBuf,
        #[command(subcommand)]
        command: SafeModeCommand,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum SyncCommand {
    /// 绑定用户自有私有 Git 仓库并初始化同步配置。
    Init {
        /// 私有 Git 仓库地址（SSH 或 HTTPS，严禁内联明文凭据）。
        remote_url: String,
        /// 同步分支（默认 `main`）。
        #[arg(long, default_value = "main")]
        branch: String,
        /// 开启可选加密凭据同步（`enc:sync:v1:`）。
        #[arg(long)]
        enable_secrets: bool,
        /// 录入已有设备生成的同步口令（缺省且开启 `--enable-secrets` 时自动生成新口令）。
        #[arg(long)]
        sync_key: Option<String>,
        /// 本机可读设备名。
        #[arg(long)]
        device_name: Option<String>,
    },
    /// 查看当前同步状态、差异与冲突列表。
    Status {
        /// 以机器可读 JSON 输出（默认即 JSON，保留开关兼容脚本）。
        #[arg(long)]
        json: bool,
    },
    /// 仅只读 `git fetch` 拉取远端元数据并计算差异，不改写本机配置。
    Fetch,
    /// 预览或应用无冲突的远端配置变更（有冲突时拒绝盲目覆写）。
    Pull {
        /// 显式应用无冲突远端变更；省略时仅预览。
        #[arg(long)]
        apply: bool,
    },
    /// 导出并提交推送本地变更。
    Push {
        /// 自定义 Git 提交信息。
        #[arg(short = 'm', long)]
        message: Option<String>,
    },
    /// 逐项解决配置冲突。
    Resolve {
        /// 冲突文件相对路径（如 `gateway/router.json`）。
        path: String,
        /// 保留本机版本。
        #[arg(long, conflicts_with = "accept_remote")]
        keep_local: bool,
        /// 采纳远端版本。
        #[arg(long, conflicts_with = "keep_local")]
        accept_remote: bool,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum AdminHeaderCommand {
    /// 列出管理密钥。
    List,
    /// 签发一把新管理密钥（明文只输出这一次）。
    Add {
        /// 备注（设备名）。
        #[arg(long, default_value = "cli")]
        label: String,
    },
    /// 吊销。
    Remove {
        /// 密钥 id。
        id: String,
    },
    /// 轮换：签发同名新密钥并吊销旧密钥。
    Rotate {
        /// 密钥 id。
        id: String,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum PluginsCommand {
    /// 列出插件：服务运行时经 IPC 查询；给了 `--plugins-dir` 时离线跑 Stage 0–2（不执行任何插件代码）。
    List {
        /// 插件根目录（离线模式）。
        #[arg(long, env = "ZENPIE_PLUGINS_DIR")]
        plugins_dir: Option<PathBuf>,
        /// 已授权权限账本（`trust-ledger.toml`）；缺省时视为空账本。
        #[arg(long)]
        ledger: Option<PathBuf>,
        /// 启用的插件 id（逗号分隔）；缺省时全部视为启用。
        #[arg(long, value_delimiter = ',')]
        active: Option<Vec<String>>,
        /// 以远端无头策略校验（拒绝 rust-dylib）。
        #[arg(long)]
        headless: bool,
        /// 以 JSON 输出。
        #[arg(long)]
        json: bool,
    },
    /// 确认插件当前的权限与摘要。
    Confirm {
        /// 插件 id。
        id: String,
        /// 用户核对过的联合 SHA-256。
        #[arg(long)]
        sha256: String,
    },
    /// 启用插件。
    Enable {
        /// 插件 id。
        id: String,
    },
    /// 停用插件。
    Disable {
        /// 插件 id。
        id: String,
    },
    /// 重新加载插件。
    Reload {
        /// 插件 id。
        id: String,
    },
    /// 管理插件来源。
    Sources {
        #[command(subcommand)]
        command: SourcesCommand,
    },
    /// 浏览插件来源中的插件（只展示，绝不自动安装）。
    Discover {
        /// 只看某个来源。
        #[arg(long)]
        source: Option<String>,
        /// 只列出新上架的插件，并在浏览后标记为已读。
        #[arg(long)]
        new: bool,
    },
    /// 检查已安装插件的更新（只比对最初安装来源）。
    CheckUpdates,
    /// 从来源或本地开发目录安装插件：先展示权限变更，需 `--sha256` 确认后落盘。
    Install {
        /// 插件 id（与 `--dev` 二选一）。
        #[arg(required_unless_present = "dev", conflicts_with = "dev")]
        id: Option<String>,
        /// 从本地开发目录安装（不参与远端索引更新，走全部 Stage 0 校验）。
        #[arg(long, conflicts_with = "source")]
        dev: Option<PathBuf>,
        /// 插件来源（缺省官方源）。
        #[arg(long)]
        source: Option<String>,
        /// 确认的联合 SHA-256（来自预览的 `new_combined_sha256`）。
        #[arg(long)]
        sha256: Option<String>,
    },
    /// 彻底卸载插件（停用、清除已授权权限并清理目录与回滚快照）。
    Remove {
        /// 插件 id。
        id: String,
    },
    /// 更新插件：不带 `--sha256` 时只展示权限变更；`--yes-unchanged-perms` 批量放行无需新增权限的更新。
    Update {
        /// 插件 id（与 `--yes-unchanged-perms` 二选一）。
        id: Option<String>,
        /// 确认的联合 SHA-256。
        #[arg(long)]
        sha256: Option<String>,
        /// 无头批量：只放行无需新增权限且未切换为本地原生插件的更新。
        #[arg(long, conflicts_with = "id")]
        yes_unchanged_perms: bool,
    },
    /// 回退到上一版本（保留 `data/`）。
    Rollback {
        /// 插件 id。
        id: String,
    },
    /// 锁定版本（不再提示更新）。
    Pin {
        /// 插件 id。
        id: String,
    },
    /// 解除版本锁定。
    Unpin {
        /// 插件 id。
        id: String,
    },
    /// 原子切换核心组件槽位到指定插件（停用同槽位旧插件并激活该插件）。
    Switch {
        /// 插件 id。
        id: String,
    },
    /// 把插件目录打成确定性 `.zenpie-plugin`（纯 Rust tar + gzip），输出 SHA-256。
    Pack {
        /// 插件目录。
        dir: PathBuf,
        /// 输出文件；缺省为 `<id>-<version>.zenpie-plugin`。
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum SourcesCommand {
    /// 列出插件来源。
    List,
    /// 添加插件来源。
    Add {
        /// 来源 id。
        id: String,
        /// 仓库地址（https）。
        repository: String,
        /// `registry.json` 地址；缺省按 GitHub 约定推导。
        #[arg(long)]
        index_url: Option<String>,
    },
    /// 删除插件来源。
    Remove {
        /// 来源 id。
        id: String,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum PeersCommand {
    /// 列出已连接的远程服务器及其实时状态。
    List,
    /// 添加一台远程服务器（AI 调用密钥立即以 `enc:v1:` 加密保存）。
    Add {
        /// 本地别名 id（如 `cloud-hk`、`corp-gpu`）。
        id: String,
        /// 远端 AI 接口 URL。
        inference_url: String,
        /// 远端 AI 调用密钥。
        #[arg(long)]
        api_key: String,
        /// 展示名（缺省同 id）。
        #[arg(long)]
        name: Option<String>,
        /// 网络范围（`local` / `intranet` / `external`；缺省按 URL 自动推断）。
        #[arg(long)]
        zone: Option<String>,
        /// 环境标签（如 `公司` / `家里` / `远端云`）。
        #[arg(long)]
        env: Option<String>,
        /// 可选管理接口 URL 提示。
        #[arg(long)]
        admin_url: Option<String>,
        /// 独立代理（`direct` / `inherit` / 代理 URL）。
        #[arg(long)]
        proxy: Option<String>,
        /// 允许局域网明文 HTTP（公网 `external` 强制拒绝）。
        #[arg(long)]
        allow_insecure_http: bool,
    },
    /// 移除一台远程服务器。
    Remove {
        /// 服务器 id。
        id: String,
    },
    /// 立即探测远程服务器并刷新模型与工具目录。
    Probe {
        /// 服务器 id。
        id: String,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum UpdateCommand {
    /// 检查是否有新的 `zenpie` 发布版本（只读 HTTPS，零遥测）。
    Check {
        /// 以 JSON 输出。
        #[arg(long)]
        json: bool,
        /// 覆盖 Releases API 地址（仅调试/测试）。
        #[arg(long, hide = true)]
        api_base: Option<String>,
        /// 覆盖下载白名单基础地址（仅调试/测试）。
        #[arg(long, hide = true)]
        download_base: Option<String>,
    },
    /// 下载、四重校验并应用 `zenpie` 单二进制更新。
    Apply {
        /// 显式确认执行原子替换（缺省时只校验并展示待更新信息）。
        #[arg(long)]
        yes: bool,
        /// 替换后不自动拉起新进程（适合 systemd / LaunchAgent 托管）。
        #[arg(long)]
        no_relaunch: bool,
        /// 覆盖 Releases API 地址（仅调试/测试）。
        #[arg(long, hide = true)]
        api_base: Option<String>,
        /// 覆盖下载白名单基础地址（仅调试/测试）。
        #[arg(long, hide = true)]
        download_base: Option<String>,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum SafeModeCommand {
    /// 查看安全模式与隔离状态。
    Status {
        /// 以 JSON 输出。
        #[arg(long)]
        json: bool,
    },
    /// 退出安全模式并清空崩溃历史。
    Clear,
    /// 解除某个插件的初始化崩溃隔离。
    Release {
        /// 插件 id。
        plugin_id: String,
    },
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
    match serde_json::to_string_pretty(value) {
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

pub(super) fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|e| panic!("无法创建 tokio 运行时：{e}"))
}

/// 经本机 IPC 调用运行中的网关，区分“服务未运行”与“服务返回业务错误”。
pub(super) fn try_ipc(
    home: Option<&PathBuf>,
    request: serde_json::Value,
) -> Result<serde_json::Value, IpcError> {
    let d = dirs(home).map_err(IpcError::Remote)?;
    let endpoint = zenpie_x::ipc::Endpoint::for_runtime(&d.runtime);
    let raw = runtime()
        .block_on(zenpie_x::ipc::call(
            &endpoint,
            &serde_json::to_vec(&request).unwrap_or_default(),
        ))
        .map_err(|e| {
            IpcError::Unavailable(format!(
                "无法连接运行中的 zenpie 网关（{}）：{e}",
                endpoint.display()
            ))
        })?;
    let v: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|e| IpcError::Remote(e.to_string()))?;
    match (v.get("ok"), v.get("err")) {
        (Some(ok), _) => Ok(ok.clone()),
        (_, Some(e)) => Err(IpcError::Remote(
            e.as_str().unwrap_or("未知错误").to_string(),
        )),
        _ => Err(IpcError::Remote("IPC 响应格式错误".into())),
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
        } => serve_ota::serve(
            home,
            inference_addr,
            admin_addr,
            headless,
            zone,
            env,
            dev_allow_private_network,
        ),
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
        PluginsCommand::Enable { id } => {
            ipc_print(home, serde_json::json!({"cmd": "plugins.enable", "id": id}))
        }
        PluginsCommand::Disable { id } => ipc_print(
            home,
            serde_json::json!({"cmd": "plugins.disable", "id": id}),
        ),
        PluginsCommand::Reload { id } => {
            ipc_print(home, serde_json::json!({"cmd": "plugins.reload", "id": id}))
        }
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
        PluginsCommand::Remove { id } => {
            ipc_print(home, serde_json::json!({"cmd": "plugins.remove", "id": id}))
        }
        PluginsCommand::Update {
            yes_unchanged_perms: true,
            ..
        } => ipc_print(home, serde_json::json!({"cmd": "plugins.update-unchanged"})),
        PluginsCommand::Update { id: None, .. } => {
            fail("需要插件 id，或使用 --yes-unchanged-perms 批量更新")
        }
        PluginsCommand::Update {
            id: Some(id),
            sha256,
            ..
        } => plugins_mcp::preview_then_apply(home, &id, None, sha256.as_deref()),
        PluginsCommand::Rollback { id } => ipc_print(
            home,
            serde_json::json!({"cmd": "plugins.rollback", "id": id}),
        ),
        PluginsCommand::Pin { id } => {
            ipc_print(home, serde_json::json!({"cmd": "plugins.pin", "id": id}))
        }
        PluginsCommand::Unpin { id } => {
            ipc_print(home, serde_json::json!({"cmd": "plugins.unpin", "id": id}))
        }
        PluginsCommand::Switch { id } => {
            ipc_print(home, serde_json::json!({"cmd": "plugins.switch", "id": id}))
        }
        PluginsCommand::Pack { dir, output } => plugins_mcp::pack(&dir, output),
    }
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
            branch,
            enable_secrets,
            sync_key,
            device_name,
        } => {
            let generate = enable_secrets && sync_key.is_none();
            let cfg = zenpie_api::SyncConfigDto {
                enabled: true,
                remote_url,
                branch,
                device_name: device_name.unwrap_or_default(),
                sync_secrets: enable_secrets,
                sync_key_phrase: sync_key,
                generate_sync_key: generate,
                ..zenpie_api::SyncConfigDto::default()
            };
            ipc_print(
                home,
                serde_json::json!({"cmd": "sync.config", "config": cfg}),
            )
        }
        SyncCommand::Status { .. } => ipc_print(home, serde_json::json!({"cmd": "sync.status"})),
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
