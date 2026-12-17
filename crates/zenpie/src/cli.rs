//! `zenpie` CLI / 无头网关命令实现（docs/architecture/01-architecture.md 的「本地服务、桌面端与远程服务器」一节）。
//!
//! - `serve`：AI 接口（3625）+ 管理接口（3626）+ 本机 IPC；首次空库启动自动生成 `0600` 主密钥与初始配对码；
//! - `key`：管理密钥、AI 调用密钥与桌面端远程服务器连接配对码（运行期走 IPC，未运行自动回退离线配置）；
//! - `stop`、`status`、`plugins`、`peers`、`sync`：经本机 IPC 委托运行中的 `zenpie serve`；
//! - `safe-mode status|clear|release`：异常停用插件恢复入口，直接读写状态目录。

pub(crate) mod agent;
pub(crate) mod keys;
mod plugins_mcp;
pub(crate) mod serve_ota;

use std::fmt;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Subcommand, ValueEnum};
use serde::Serialize;

pub(crate) use serve_ota::drain_daemon_for_manifest;

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// 查看版本信息；`--json` 输出 JSON 格式。
    Version {
        /// 以 JSON 输出，便于脚本与桌面应用解析。
        #[arg(long)]
        json: bool,
    },
    /// 启动 ZenPie 服务（AI 接口与管理接口）。
    Serve {
        /// AI 接口监听地址。
        #[arg(long, default_value = "127.0.0.1:3625")]
        inference_addr: std::net::SocketAddr,
        /// 管理接口监听地址。
        #[arg(long, default_value = "127.0.0.1:3626")]
        admin_addr: std::net::SocketAddr,
        /// 服务器无界面模式：禁用本地原生插件，首次启动在容器/终端自动生成密钥或使用环境变量主密钥。
        #[arg(long)]
        headless: bool,
        /// 当前网络范围（local=本机 / intranet=局域网 / external=公网）。
        #[arg(long, env = "ZENPIE_ZONE")]
        zone: Option<String>,
        /// 环境备注（如 家里 / 公司 / 云服务器）。
        #[arg(long, env = "ZENPIE_ENV")]
        env: Option<String>,
        /// 允许插件访问本机回环 / 私有地址与明文 HTTP（仅开发调试）。
        #[arg(long, hide = true)]
        dev_allow_private_network: bool,
        /// 允许启动用户配置的 stdio MCP 进程（无头模式默认关闭）。
        #[arg(long, env = "ZENPIE_ALLOW_STDIO_MCP")]
        allow_stdio_mcp: bool,
    },
    /// 等待当前请求完成后停止服务。
    Stop,
    /// 查看当前服务运行状态。
    Status,
    /// 将本机标准输入输出（stdio）连接到 ZenPie 的 /mcp 工具接口。
    Mcp {
        /// 关联的 AI 工具标识（用于按工具过滤可用 MCP 工具列表）。
        #[arg(long)]
        profile: Option<String>,
        /// 指定 AI 调用密钥（省略时自动生成临时密钥并在退出后销毁）。
        #[arg(long, env = "ZENPIE_API_KEY")]
        api_key: Option<String>,
    },
    /// 管理「管理密钥」与「AI 调用密钥」，或输出远程服务器一键连接配对串（zenpie://connect）。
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
    /// 连接与管理远程服务器。
    Peers {
        #[command(subcommand)]
        command: PeersCommand,
    },
    /// 通过私有 Git 仓库在多台电脑间同步配置。
    Sync {
        #[command(subcommand)]
        command: SyncCommand,
    },
    /// 检查并安装版本更新。
    Update {
        #[command(subcommand)]
        command: UpdateCommand,
    },
    /// 安全模式与异常停用插件恢复。
    SafeMode {
        /// 状态目录。
        #[arg(long, env = "ZENPIE_STATE_DIR")]
        state_dir: PathBuf,
        #[command(subcommand)]
        command: SafeModeCommand,
    },
    /// 启动受管 AI 工具包装器（`run` / `env`）。
    Agent {
        #[command(subcommand)]
        command: agent::AgentCommand,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum SyncCommand {
    /// 绑定私有远程仓库并初始化多设备同步（适配任意 `remote-sync` 后端插件）。
    Init {
        /// 目标私有仓库（如 `用户名/仓库名` 或完整仓库 URL；也可改用 `--url` 或 `--owner` + `--repo`）。
        #[arg(value_name = "TARGET")]
        remote_url: Option<String>,
        /// 远程仓库 URL 或短标识（等价于位置参数 TARGET）。
        #[arg(long = "url", value_name = "URL")]
        url: Option<String>,
        /// 远程仓库所属者 / 命名空间（配合 `--repo` 使用）。
        #[arg(long)]
        owner: Option<String>,
        /// 远程仓库名称（配合 `--owner` 使用）。
        #[arg(long)]
        repo: Option<String>,
        /// 同步分支（默认 `main`）。
        #[arg(long, default_value = "main")]
        branch: String,
        /// 远程仓库访问令牌 / PAT（保存于 `.zenpie/data/sync-git.token`，0600 文件）。
        #[arg(long, env = "ZENPIE_SYNC_GIT_TOKEN")]
        token: Option<String>,
        /// 端到端加密同步已保存的密钥。
        #[arg(long)]
        enable_secrets: bool,
        /// 输入已有电脑生成的同步恢复口令（省略且开启 `--enable-secrets` 时自动生成新口令）。
        #[arg(long)]
        sync_key: Option<String>,
        /// 当前电脑显示名称。
        #[arg(long)]
        device_name: Option<String>,
    },
    /// 测试当前配置的私有仓库与访问令牌连通性。
    Test,
    /// 查看同步状态、配置差异与配置冲突。
    Status {
        /// 以 JSON 输出（默认即 JSON，保留开关兼容脚本）。
        #[arg(long)]
        json: bool,
    },
    /// 拉取远程仓库信息并计算配置差异，不修改本机配置。
    Fetch,
    /// 预览或应用无冲突的远程配置变更（存在配置冲突时不会直接覆盖）。
    Pull {
        /// 立即应用无冲突的远程配置变更；省略时仅预览变更。
        #[arg(long)]
        apply: bool,
    },
    /// 导出本地配置并推送到远程仓库。
    Push {
        /// 自定义同步提交说明。
        #[arg(short = 'm', long)]
        message: Option<String>,
    },
    /// 选择保留哪一版以解决配置冲突。
    Resolve {
        /// 冲突文件相对路径（如 `gateway/router.json`）。
        path: String,
        /// 保留本机版本。
        #[arg(long, conflicts_with = "accept_remote")]
        keep_local: bool,
        /// 采用远程版本。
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
    /// 列出已安装插件；传入 `--plugins-dir` 时校验本地插件清单与 Wasm 模块（不运行插件代码）。
    List {
        /// 插件根目录（离线模式）。
        #[arg(long, env = "ZENPIE_PLUGINS_DIR")]
        plugins_dir: Option<PathBuf>,
        /// 已授权权限记录文件（`trust-ledger.toml`）；省略时视为空记录。
        #[arg(long)]
        ledger: Option<PathBuf>,
        /// 启用的插件 id（逗号分隔）；省略时全部视为启用。
        #[arg(long, value_delimiter = ',')]
        active: Option<Vec<String>>,
        /// 按服务器无界面模式校验（禁用本地原生插件）。
        #[arg(long)]
        headless: bool,
        /// 以 JSON 输出。
        #[arg(long)]
        json: bool,
    },
    /// 确认插件所需权限与校验摘要。
    Confirm {
        /// 插件 id。
        id: String,
        /// 已核对的 SHA-256 校验摘要。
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
    /// 浏览插件来源中的可用插件（仅展示，不自动安装）。
    Discover {
        /// 只看某个插件来源。
        #[arg(long)]
        source: Option<String>,
        /// 只列出新上架的插件，并在浏览后标记为已读。
        #[arg(long)]
        new: bool,
    },
    /// 检查已安装插件的更新（仅对比最初安装的插件来源）。
    CheckUpdates,
    /// 从插件来源或本地开发目录安装插件：先展示所需权限，传入 `--sha256` 确认后完成安装。
    Install {
        /// 插件 id（与 `--dev` 二选一）。
        #[arg(required_unless_present = "dev", conflicts_with = "dev")]
        id: Option<String>,
        /// 从本地开发目录安装（不参与在线更新，同样执行安装前权限确认）。
        #[arg(long, conflicts_with = "source")]
        dev: Option<PathBuf>,
        /// 插件来源（默认官方来源）。
        #[arg(long)]
        source: Option<String>,
        /// 确认的 SHA-256 校验摘要（来自预览输出的 `new_combined_sha256`）。
        #[arg(long)]
        sha256: Option<String>,
    },
    /// 卸载插件（停用插件、清除已授权权限并清理目录与旧版本备份）。
    Remove {
        /// 插件 id。
        id: String,
    },
    /// 更新插件：省略 `--sha256` 时先展示权限变更；`--yes-unchanged-perms` 一键更新无需新增权限的插件。
    Update {
        /// 插件 id（与 `--yes-unchanged-perms` 二选一）。
        id: Option<String>,
        /// 确认的 SHA-256 校验摘要。
        #[arg(long)]
        sha256: Option<String>,
        /// 一键更新无需新增权限且未切换为本地原生插件的常规插件。
        #[arg(long, conflicts_with = "id")]
        yes_unchanged_perms: bool,
    },
    /// 回退到上一版本（保留插件 `data/` 数据）。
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
    /// 切换启用指定核心组件（自动停用同类型旧组件）。
    Switch {
        /// 插件 id。
        id: String,
    },
    /// 将插件目录打包为 `.zenpie-plugin` 安装包并输出 SHA-256 校验摘要。
    Pack {
        /// 插件目录。
        dir: PathBuf,
        /// 输出文件路径；省略时为 `<id>-<version>.zenpie-plugin`。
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
    /// 列出已连接的远程服务器及在线状态。
    List,
    /// 连接并添加一台远程服务器（AI 调用密钥自动加密保存）。
    Add {
        /// 服务器标识（如 `cloud-hk`、`corp-gpu`）。
        id: String,
        /// 远程服务器 AI 接口地址。
        inference_url: String,
        /// 远程服务器 AI 调用密钥。
        #[arg(long)]
        api_key: String,
        /// 显示名称（默认与服务器标识相同）。
        #[arg(long)]
        name: Option<String>,
        /// 网络范围（`local`=本机 / `intranet`=局域网 / `external`=公网；默认按地址自动识别）。
        #[arg(long)]
        zone: Option<String>,
        /// 环境备注（如 `家里` / `公司` / `云服务器`）。
        #[arg(long)]
        env: Option<String>,
        /// 远程服务器管理接口地址（选填）。
        #[arg(long)]
        admin_url: Option<String>,
        /// 独立代理设置（`direct` / `inherit` / 代理地址）。
        #[arg(long)]
        proxy: Option<String>,
        /// 允许在受信任的局域网使用 HTTP 明文连接（公网 `external` 始终要求 HTTPS）。
        #[arg(long)]
        allow_insecure_http: bool,
    },
    /// 移除一台远程服务器。
    Remove {
        /// 服务器标识。
        id: String,
    },
    /// 测试远程服务器连接并刷新可用模型与工具列表。
    Probe {
        /// 服务器标识。
        id: String,
    },
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum CliUpdateChannel {
    /// 仅接收正式版本（默认）。
    Stable,
    /// 同时接收正式版本与 `-rc.N` 预发布候选版。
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

#[derive(Debug, Subcommand)]
pub(crate) enum UpdateCommand {
    /// 检查是否有新版本可用。
    Check {
        /// 以 JSON 输出。
        #[arg(long)]
        json: bool,
        /// 指定更新通道（省略时读取 `<config>/update-prefs.json`，默认 `stable`）。
        #[arg(long, value_enum)]
        channel: Option<CliUpdateChannel>,
        /// 临时开启预发布通道（等价于 `--channel prerelease`）。
        #[arg(long, conflicts_with = "channel")]
        prerelease: bool,
        /// 覆盖 Releases API 地址（仅调试/测试）。
        #[arg(long, hide = true)]
        api_base: Option<String>,
        /// 覆盖下载白名单基础地址（仅调试/测试）。
        #[arg(long, hide = true)]
        download_base: Option<String>,
    },
    /// 下载、校验并安装新版本。
    Apply {
        /// 确认下载并替换安装新版本（省略时仅校验并展示待更新版本信息）。
        #[arg(long)]
        yes: bool,
        /// 更新完成后不自动重启服务（适合容器或系统服务管理器托管）。
        #[arg(long)]
        no_relaunch: bool,
        /// 指定更新通道（省略时读取 `<config>/update-prefs.json`，默认 `stable`）。
        #[arg(long, value_enum)]
        channel: Option<CliUpdateChannel>,
        /// 临时开启预发布通道（等价于 `--channel prerelease`）。
        #[arg(long, conflicts_with = "channel")]
        prerelease: bool,
        /// 覆盖 Releases API 地址（仅调试/测试）。
        #[arg(long, hide = true)]
        api_base: Option<String>,
        /// 覆盖下载白名单基础地址（仅调试/测试）。
        #[arg(long, hide = true)]
        download_base: Option<String>,
    },
    /// 查看或开关「网关空闲时自动重启更新」（写入 `<config>/update-prefs.json`）。
    Auto {
        /// 开启网关空闲自动重启更新。
        #[arg(long, conflicts_with = "off")]
        on: bool,
        /// 关闭网关空闲自动重启更新。
        #[arg(long, conflicts_with = "on")]
        off: bool,
        /// 以 JSON 输出。
        #[arg(long)]
        json: bool,
    },
}

#[derive(Debug, Subcommand)]
pub(crate) enum SafeModeCommand {
    /// 查看安全模式与异常停用插件状态。
    Status {
        /// 以 JSON 输出。
        #[arg(long)]
        json: bool,
    },
    /// 退出安全模式并清空崩溃记录。
    Clear,
    /// 恢复某个异常停用的插件。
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

#[expect(
    unsafe_code,
    reason = "Invokes linked mimalloc mi_collect to reclaim freed allocator arenas in zenpie serve and tray-idle GUI"
)]
pub(crate) mod process_memory {
    unsafe extern "C" {
        fn mi_collect(force: bool);
    }

    pub(crate) fn collect_allocator_force(force: bool) {
        // SAFETY: `mimalloc::MiMalloc` is this binary's `#[global_allocator]` and
        // `libmimalloc-sys` compiles `mi_collect` unconditionally in `static.c`.
        unsafe { mi_collect(force) };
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
const WORKER_THREAD_STACK_SIZE: usize = 1024 * 1024;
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

/// 进程内共享的轻量单线程 Tokio 运行时，供短命 CLI IPC 与 OTA 检查复用，避免反复建拆多线程池。
pub(super) fn cli_runtime() -> &'static tokio::runtime::Runtime {
    static RT: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap_or_else(|e| panic!("无法创建 tokio 运行时：{e}"))
    })
}

/// 经本机 IPC 调用运行中的网关，区分“服务未运行”与“服务返回业务错误”。
pub(super) fn try_ipc(
    home: Option<&PathBuf>,
    request: serde_json::Value,
) -> Result<serde_json::Value, IpcError> {
    let d = dirs(home).map_err(IpcError::Remote)?;
    let endpoint = zenpie_x::ipc::Endpoint::for_runtime(&d.runtime);
    let raw = cli_runtime()
        .block_on(zenpie_x::ipc::call(
            &endpoint,
            &serde_json::to_vec(&request).unwrap_or_default(),
        ))
        .map_err(|e| {
            IpcError::Unavailable(format!(
                "无法连接运行中的本地服务（{}）：{e}",
                endpoint.display()
            ))
        })?;
    let mut v: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|e| IpcError::Remote(e.to_string()))?;
    if let Some(obj) = v.as_object_mut() {
        if let Some(ok) = obj.remove("ok") {
            return Ok(ok);
        }
        if let Some(e) = obj.get("err") {
            return Err(IpcError::Remote(
                e.as_str().unwrap_or("未知错误").to_string(),
            ));
        }
    }
    Err(IpcError::Remote("IPC 响应格式错误".into()))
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
            fail("请提供插件 id，或传入 --yes-unchanged-perms 一键更新常规插件")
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
            let generate = enable_secrets && sync_key.is_none();
            let cfg = zenpie_api::SyncConfigDto {
                enabled: true,
                remote_url: eff_url,
                github_owner: eff_owner,
                github_repo: eff_repo,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_worker_threads_clamped_and_honors_env_override() {
        assert_eq!(resolve_worker_threads(None, 1), 2);
        assert_eq!(resolve_worker_threads(None, 2), 2);
        assert_eq!(resolve_worker_threads(None, 3), 3);
        assert_eq!(resolve_worker_threads(None, 4), 4);
        assert_eq!(resolve_worker_threads(None, 16), 4);
        assert_eq!(resolve_worker_threads(Some("6"), 16), 6);
        assert_eq!(resolve_worker_threads(Some(" 1 "), 16), 1);
        // Zero or invalid values fall back to clamped parallelism.
        assert_eq!(resolve_worker_threads(Some("0"), 16), 4);
        assert_eq!(resolve_worker_threads(Some("abc"), 2), 2);
        assert_eq!(resolve_worker_threads(Some(""), 8), 4);
    }

    #[test]
    fn runtime_builder_succeeds_with_bounded_pool_and_stack() {
        let rt = runtime();
        let sum = rt.block_on(async { 2usize + 2 });
        assert_eq!(sum, 4);
    }

    #[test]
    fn sync_init_accepts_positional_url_and_owner_repo_flags() {
        use clap::Parser;

        use crate::Cli;

        let c1 = Cli::try_parse_from(["zenpie", "sync", "init", "alice/cfg", "--token", "t1"])
            .expect("positional target");
        assert!(matches!(
            c1.command,
            Some(Command::Sync {
                command: SyncCommand::Init {
                    remote_url: Some(ref r),
                    url: None,
                    ..
                }
            }) if r == "alice/cfg"
        ));

        let c2 = Cli::try_parse_from([
            "zenpie", "sync", "init", "--owner", "alice", "--repo", "cfg", "--branch", "dev",
            "--token", "t2",
        ])
        .expect("owner+repo flags");
        assert!(matches!(
            c2.command,
            Some(Command::Sync {
                command: SyncCommand::Init {
                    owner: Some(ref o),
                    repo: Some(ref r),
                    ..
                }
            }) if o == "alice" && r == "cfg"
        ));

        let c3 = Cli::try_parse_from([
            "zenpie",
            "sync",
            "init",
            "--url",
            "https://git.example.com/alice/cfg.git",
        ])
        .expect("--url flag");
        assert!(matches!(
            c3.command,
            Some(Command::Sync {
                command: SyncCommand::Init {
                    url: Some(ref u),
                    ..
                }
            }) if u == "https://git.example.com/alice/cfg.git"
        ));
    }
}
