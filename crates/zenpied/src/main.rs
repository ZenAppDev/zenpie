//! zenpied 命令行入口（01-architecture.md §2.1）。
//!
//! - `serve`：双端口双平面网关（推理面 3625 / 管理面 3626）+ 本机 IPC；
//! - `stop`、`status`、`admin-header list|add|remove|rotate`、`plugins confirm|enable|disable|reload`：
//!   经本机 IPC 委托运行中的 `zenpied`（§2.1，数据目录唯一写入者）；
//! - `plugins list`：守护进程在运行时经 IPC 查询，否则（或给了 `--plugins-dir`）离线跑 Stage 0–2；
//! - `safe-mode status|clear|release`：Stage 7 修复入口，直接读写状态目录（安全模式下也必须可用）。
//!
//! 全局 `--home <dir>` 等价于 `ZENPIE_HOME`，把全部数据收拢到该目录（测试、便携、容器）。

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(all(windows, target_env = "msvc"))]
extern crate vc_ltl as _;

use clap::{Parser, Subcommand};
use serde::Serialize;
use zenpie_host::probe::CrashGuard;
use zenpie_host::{
    Candidate, GateOutcome, HostPolicy, TrustLedger, Version, digest_dir, gate, scan_root,
};

/// zenpie 网关守护进程。
#[derive(Debug, Parser)]
#[command(name = "zenpied", version, about, long_about = None)]
struct Cli {
    /// 实例根目录（等价于 `ZENPIE_HOME`）。
    #[arg(long, global = true, env = "ZENPIE_HOME")]
    home: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// 打印版本信息；`--json` 输出机器可读结果。
    Version {
        /// 以 JSON 输出，便于脚本与桌面端解析。
        #[arg(long)]
        json: bool,
    },
    /// 启动网关：双端口双平面 + 本机 IPC。
    Serve {
        /// 推理面监听地址。
        #[arg(long, default_value = "127.0.0.1:3625")]
        inference_addr: std::net::SocketAddr,
        /// 管理面监听地址。
        #[arg(long, default_value = "127.0.0.1:3626")]
        admin_addr: std::net::SocketAddr,
        /// 远端无头策略：拒绝 `rust-dylib` 插件，且主密钥必须由 `ZENPIE_MASTER_KEY` 或已有密钥文件提供。
        #[arg(long)]
        headless: bool,
        /// 本节点安全域（`local` / `intranet` / `external`）。
        #[arg(long, env = "ZENPIE_ZONE")]
        zone: Option<String>,
        /// 本节点环境标签（如 `公司` / `家里` / `远端云`）。
        #[arg(long, env = "ZENPIE_ENV")]
        env: Option<String>,
        /// 允许插件访问本机回环 / 私有地址与明文 HTTP（仅开发调试）。
        #[arg(long, hide = true)]
        dev_allow_private_network: bool,
    },
    /// 让运行中的网关排空后退出。
    Stop,
    /// 查看运行中网关的状态。
    Status,
    /// 将本机 stdio JSON-RPC 2.0 桥接到运行中网关的 `/mcp` 端点（供不支持远程 HTTP 的 MCP 客户端使用）。
    Mcp {
        /// 绑定的 Agent profile 名称（用于按 Agent 过滤可见工具目录）。
        #[arg(long)]
        profile: Option<String>,
        /// 指定推理面 API Key（缺省时经本机 IPC 签发临时 Key 并在退出时自动吊销）。
        #[arg(long, env = "ZENPIE_API_KEY")]
        api_key: Option<String>,
    },
    /// 管理面多设备管理 Key（`X-Zenpie-Admin-Key`）。
    AdminHeader {
        #[command(subcommand)]
        command: AdminHeaderCommand,
    },
    /// 插件管理。
    Plugins {
        #[command(subcommand)]
        command: PluginsCommand,
    },
    /// 多实例对等联邦节点管理（08-multi-instance-federation.md）。
    Peers {
        #[command(subcommand)]
        command: PeersCommand,
    },
    /// 基于私有 Git 仓库的跨设备配置安全同步（13-cross-device-sync.md）。
    Sync {
        #[command(subcommand)]
        command: SyncCommand,
    },
    /// 无头 `zenpied` OTA 自更新（04-cicd-ota.md §5.6）。
    Update {
        #[command(subcommand)]
        command: UpdateCommand,
    },
    /// 安全模式与插件隔离（Stage 7）。
    SafeMode {
        /// 状态目录。
        #[arg(long, env = "ZENPIE_STATE_DIR")]
        state_dir: PathBuf,
        #[command(subcommand)]
        command: SafeModeCommand,
    },
}

#[derive(Debug, Subcommand)]
enum SyncCommand {
    /// 绑定用户自有私有 Git 仓库并初始化同步配置。
    Init {
        /// 私有 Git 仓库地址（SSH 或 HTTPS，严禁内联明文凭据）。
        remote_url: String,
        /// 同步分支（默认 `main`）。
        #[arg(long, default_value = "main")]
        branch: String,
        /// 开启可选 E2EE 凭据同步（`enc:sync:v1:`）。
        #[arg(long)]
        enable_secrets: bool,
        /// 录入已有设备生成的 SyncKey 恢复口令（缺省且开启 `--enable-secrets` 时自动生成一把新口令）。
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
    /// 仅只读 `git fetch` 拉取远端元数据并计算三方 Diff，不改写本机配置。
    Fetch,
    /// 预览或应用无冲突的远端配置变更（有冲突时拒绝盲目覆写）。
    Pull {
        /// 显式应用无冲突远端变更；省略时仅预览。
        #[arg(long)]
        apply: bool,
    },
    /// 规范导出并提交推送本地变更。
    Push {
        /// 自定义 Git 提交信息。
        #[arg(short = 'm', long)]
        message: Option<String>,
    },
    /// 逐项解决三方并发冲突。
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
enum AdminHeaderCommand {
    /// 列出管理 Key。
    List,
    /// 签发一把新管理 Key（明文只输出这一次）。
    Add {
        /// 备注（设备名）。
        #[arg(long, default_value = "cli")]
        label: String,
    },
    /// 吊销。
    Remove {
        /// Key id。
        id: String,
    },
    /// 轮换：签发同名新 Key 并吊销旧 Key。
    Rotate {
        /// Key id。
        id: String,
    },
}

#[derive(Debug, Subcommand)]
enum PluginsCommand {
    /// 列出插件：守护进程运行时经 IPC 查询；给了 `--plugins-dir` 时离线跑 Stage 0–2（不执行任何插件代码）。
    List {
        /// 插件根目录（离线模式）。
        #[arg(long, env = "ZENPIE_PLUGINS_DIR")]
        plugins_dir: Option<PathBuf>,
        /// 信任账本（`trust-ledger.toml`）；缺省时视为空账本。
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
    /// 确认插件当前的权限与摘要（写入信任账本）。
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
    /// 热重载插件（旁路构建新一代、原子切流）。
    Reload {
        /// 插件 id。
        id: String,
    },
    /// 管理索引订阅源。
    Sources {
        #[command(subcommand)]
        command: SourcesCommand,
    },
    /// 浏览订阅源中的插件（只展示，绝不自动安装）。
    Discover {
        /// 只看某个源。
        #[arg(long)]
        source: Option<String>,
        /// 只列出新上架的插件，并在浏览后标记为已读。
        #[arg(long)]
        new: bool,
    },
    /// 检查已安装插件的更新（只比对最初安装来源）。
    CheckUpdates,
    /// 从索引或本地开发目录安装插件：先展示权限 Diff，需 `--sha256` 回传确认的联合摘要才会落盘。
    Install {
        /// 插件 id（与 `--dev` 二选一）。
        #[arg(required_unless_present = "dev", conflicts_with = "dev")]
        id: Option<String>,
        /// 从本地开发目录安装（不参与远端索引更新，走全部 Stage 0 校验）。
        #[arg(long, conflicts_with = "source")]
        dev: Option<PathBuf>,
        /// 订阅源（缺省官方源）。
        #[arg(long)]
        source: Option<String>,
        /// 确认的联合 SHA-256（来自 Diff 的 `new_combined_sha256`）。
        #[arg(long)]
        sha256: Option<String>,
    },
    /// 彻底卸载插件（停用、吊销信任账本并清理目录与回滚快照）。
    Remove {
        /// 插件 id。
        id: String,
    },
    /// 更新插件：不带 `--sha256` 时只展示 Diff；`--yes-unchanged-perms` 批量放行权限未扩张的更新。
    Update {
        /// 插件 id（与 `--yes-unchanged-perms` 二选一）。
        id: Option<String>,
        /// 确认的联合 SHA-256。
        #[arg(long)]
        sha256: Option<String>,
        /// 无头批量：只放行权限未扩张且未升格 rust-dylib 的更新。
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
    /// 原子切换独占槽位到指定插件（停用同槽位旧插件并激活该插件）。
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
enum SourcesCommand {
    /// 列出订阅源。
    List,
    /// 添加订阅源。
    Add {
        /// 源 id。
        id: String,
        /// 仓库地址（https）。
        repository: String,
        /// `registry.json` 地址；缺省按 GitHub 约定推导。
        #[arg(long)]
        index_url: Option<String>,
    },
    /// 删除订阅源。
    Remove {
        /// 源 id。
        id: String,
    },
}

#[derive(Debug, Subcommand)]
enum PeersCommand {
    /// 列出已关联的对等节点及其实时状态。
    List,
    /// 添加一个对等节点（推理 API Key 立即以 `enc:v1:` 加密保存）。
    Add {
        /// 本地别名 id（如 `cloud-hk`、`corp-gpu`）。
        id: String,
        /// 对端推理面 URL。
        inference_url: String,
        /// 对端推理 API Key。
        #[arg(long)]
        api_key: String,
        /// 展示名（缺省同 id）。
        #[arg(long)]
        name: Option<String>,
        /// 安全域（`local` / `intranet` / `external`；缺省按 URL 自动推断）。
        #[arg(long)]
        zone: Option<String>,
        /// 环境标签（如 `公司` / `家里` / `远端云`）。
        #[arg(long)]
        env: Option<String>,
        /// 可选管理面 URL 提示。
        #[arg(long)]
        admin_url: Option<String>,
        /// 独立代理（`direct` / `inherit` / 代理 URL）。
        #[arg(long)]
        proxy: Option<String>,
        /// 允许受信内网明文 HTTP（公网 `external` 强制拒绝）。
        #[arg(long)]
        allow_insecure_http: bool,
    },
    /// 移除一个对等节点。
    Remove {
        /// 节点 id。
        id: String,
    },
    /// 立即探测对等节点并刷新自有目录。
    Probe {
        /// 节点 id。
        id: String,
    },
}

#[derive(Debug, Subcommand)]
enum UpdateCommand {
    /// 检查是否有新的无头 `zenpied` 正式版本（只读 HTTPS，零遥测）。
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
    /// 下载、四重校验并应用无头 `zenpied` 更新。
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
enum SafeModeCommand {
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
    /// 当前阶段：M0 加载器原型（Stage 0–7），网关双平面尚未接入。
    stage: &'static str,
}

#[derive(Debug, Serialize)]
struct PluginRow {
    id: String,
    version: String,
    kind: String,
    sha256: Option<String>,
    outcome: String,
}

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("zenpied: {msg}");
    ExitCode::FAILURE
}

fn print_json<T: Serialize>(value: &T) -> ExitCode {
    match serde_json::to_string_pretty(value) {
        Ok(s) => {
            println!("{s}");
            ExitCode::SUCCESS
        }
        Err(e) => fail(e),
    }
}

fn plugins_list(
    plugins_dir: PathBuf,
    ledger: Option<PathBuf>,
    active: Option<Vec<String>>,
    headless: bool,
    json: bool,
) -> ExitCode {
    let policy = if headless {
        HostPolicy::headless()
    } else {
        HostPolicy::default()
    };
    let scan = scan_root(&plugins_dir, &policy);
    let ledger = match ledger {
        Some(path) => match std::fs::read_to_string(&path).map(|t| TrustLedger::from_toml(&t)) {
            Ok(Ok(l)) => l,
            Ok(Err(e)) => return fail(format!("信任账本 {} 不合法：{e}", path.display())),
            Err(e) => return fail(format!("读取信任账本 {} 失败：{e}", path.display())),
        },
        None => TrustLedger::new(),
    };
    let mut rows = Vec::new();
    let mut candidates = Vec::new();
    for dir in &scan.plugins {
        match digest_dir(&dir.path, &dir.manifest) {
            Ok(sha256) => candidates.push(Candidate {
                manifest: dir.manifest.clone(),
                sha256,
                source: dir.manifest.repository.clone(),
            }),
            Err(e) => rows.push(PluginRow {
                id: dir.manifest.id.clone(),
                version: dir.manifest.version.clone(),
                kind: format!("{:?}", dir.manifest.kind),
                sha256: None,
                outcome: format!("rejected: {e}"),
            }),
        }
    }
    let active: BTreeSet<String> = active.map_or_else(
        || candidates.iter().map(|c| c.id().to_string()).collect(),
        |v| v.into_iter().collect(),
    );
    let host_version: Version = env!("CARGO_PKG_VERSION")
        .parse()
        .unwrap_or(Version::new(0, 0, 0));
    let report = gate(&candidates, &active, &ledger, host_version);
    for c in &candidates {
        let outcome = match report.outcome(c.id()) {
            Some(GateOutcome::Ready) => "ready".to_string(),
            Some(other) => format!("{other:?}"),
            None => "inactive".to_string(),
        };
        rows.push(PluginRow {
            id: c.id().to_string(),
            version: c.manifest.version.clone(),
            kind: format!("{:?}", c.manifest.kind),
            sha256: Some(c.sha256.clone()),
            outcome,
        });
    }
    for (path, err) in &scan.failures {
        rows.push(PluginRow {
            id: path.display().to_string(),
            version: String::new(),
            kind: String::new(),
            sha256: None,
            outcome: format!("scan failed: {err}"),
        });
    }
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    if json {
        return print_json(&rows);
    }
    for r in &rows {
        let sha = r.sha256.as_deref().map_or("-", |s| &s[..12.min(s.len())]);
        println!(
            "{:<24} {:<10} {:<12} {:<14} {}",
            r.id, r.version, r.kind, sha, r.outcome
        );
    }
    ExitCode::SUCCESS
}

fn safe_mode(state_dir: PathBuf, command: SafeModeCommand) -> ExitCode {
    let guard = match CrashGuard::open(&state_dir) {
        Ok(g) => g,
        Err(e) => return fail(format!("打开状态目录 {} 失败：{e}", state_dir.display())),
    };
    match command {
        SafeModeCommand::Status { json } => {
            let safe = match guard.safe_mode() {
                Ok(s) => s,
                Err(e) => return fail(e),
            };
            if json {
                return print_json(&serde_json::json!({
                    "safe_mode": safe,
                    "quarantined": guard.quarantined(),
                }));
            }
            match &safe {
                Some(s) => println!("安全模式：已开启（{}）", s.reason),
                None => println!("安全模式：未开启"),
            }
            for q in guard.quarantined() {
                println!("已隔离：{} {} sha256={}", q.plugin_id, q.version, q.sha256);
            }
            ExitCode::SUCCESS
        }
        SafeModeCommand::Clear => match guard.clear_safe_mode() {
            Ok(true) => {
                println!("已退出安全模式");
                ExitCode::SUCCESS
            }
            Ok(false) => {
                println!("当前未处于安全模式");
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        SafeModeCommand::Release { plugin_id } => match guard.release(&plugin_id) {
            Ok(true) => {
                println!("已解除 {plugin_id} 的隔离");
                ExitCode::SUCCESS
            }
            Ok(false) => fail(format!("{plugin_id} 不在隔离列表中")),
            Err(e) => fail(e),
        },
    }
}

fn dirs(home: Option<&PathBuf>) -> Result<zenpie_x::dirs::Dirs, String> {
    match home {
        Some(h) => Ok(zenpie_x::dirs::Dirs::under(h)),
        None => {
            let d = zenpie_x::dirs::Dirs::resolve(None).map_err(|e| e.to_string())?;
            if let Ok(Some(report)) = d.migrate_legacy_if_needed(None) {
                tracing::info!(
                    from = %report.legacy_data_dir,
                    copied = report.copied_entries.len(),
                    "已从历史目录无损迁移至 ~/.zenpie/"
                );
            }
            Ok(d)
        }
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap_or_else(|e| panic!("无法创建 tokio 运行时：{e}"))
}

/// 经本机 IPC 调用运行中的网关。
fn ipc(home: Option<&PathBuf>, request: serde_json::Value) -> Result<serde_json::Value, String> {
    let d = dirs(home)?;
    let endpoint = zenpie_x::ipc::Endpoint::for_runtime(&d.runtime);
    let raw = runtime()
        .block_on(zenpie_x::ipc::call(
            &endpoint,
            &serde_json::to_vec(&request).unwrap_or_default(),
        ))
        .map_err(|e| format!("无法连接运行中的 zenpied（{}）：{e}", endpoint.display()))?;
    let v: serde_json::Value = serde_json::from_slice(&raw).map_err(|e| e.to_string())?;
    match (v.get("ok"), v.get("err")) {
        (Some(ok), _) => Ok(ok.clone()),
        (_, Some(e)) => Err(e.as_str().unwrap_or("未知错误").to_string()),
        _ => Err("IPC 响应格式错误".into()),
    }
}

fn ipc_print(home: Option<&PathBuf>, request: serde_json::Value) -> ExitCode {
    match ipc(home, request) {
        Ok(serde_json::Value::String(s)) => {
            println!("{s}");
            ExitCode::SUCCESS
        }
        Ok(v) => print_json(&v),
        Err(e) => fail(e),
    }
}

/// 从本地开发目录暂存并展示 Diff；给了 `--sha256` 且一致才落盘。
fn preview_dev_then_apply(
    home: Option<&PathBuf>,
    dir: &std::path::Path,
    sha256: Option<&str>,
) -> ExitCode {
    let abs = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let diff = match ipc(
        home,
        serde_json::json!({"cmd": "plugins.preview-dev", "dir": abs.to_string_lossy()}),
    ) {
        Ok(d) => d,
        Err(e) => return fail(e),
    };
    let Some(confirmed) = sha256 else {
        eprintln!("核对下面的权限 Diff 后，用 --sha256 <new_combined_sha256> 确认：");
        return print_json(&diff);
    };
    let Some(id) = diff.get("id").and_then(serde_json::Value::as_str) else {
        return fail("预览响应缺少插件 id");
    };
    ipc_print(
        home,
        serde_json::json!({"cmd": "plugins.apply", "id": id, "sha256": confirmed}),
    )
}

/// stdio MCP 桥接：逐行读入 JSON-RPC 2.0 请求，转发至运行中 `zenpied` 的 `http://<inference>/mcp`。
fn mcp_stdio(home: Option<&PathBuf>, profile: Option<String>, api_key: Option<String>) -> ExitCode {
    use std::io::{BufRead, Write};

    let status = match ipc(home, serde_json::json!({"cmd": "status"})) {
        Ok(v) => v,
        Err(e) => return fail(e),
    };
    let Some(inference_addr) = status
        .get("inference_addr")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return fail("运行中的 zenpied 未报告 inference_addr");
    };
    let url = format!("http://{inference_addr}/mcp");

    let (token, ephemeral_id) = match api_key.filter(|k| !k.trim().is_empty()) {
        Some(k) => (k, None),
        None => {
            let label = format!("mcp-stdio:{}", profile.as_deref().unwrap_or("default"));
            match ipc(
                home,
                serde_json::json!({
                    "cmd": "api-key.add",
                    "label": label,
                    "agent": profile,
                }),
            ) {
                Ok(v) => {
                    let id = v
                        .get("id")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string);
                    let secret = v
                        .get("secret")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string);
                    match (id, secret) {
                        (Some(id), Some(secret)) => (secret, Some(id)),
                        _ => return fail("经 IPC 签发临时 API Key 失败：响应缺少字段"),
                    }
                }
                Err(e) => return fail(format!("无法签发 MCP stdio 临时 API Key：{e}")),
            }
        }
    };

    let rt = runtime();
    let client = match zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..zenpie_core::net::NetConfig::default()
    }) {
        Ok(c) => c,
        Err(e) => {
            if let Some(id) = &ephemeral_id {
                let _ = ipc(home, serde_json::json!({"cmd": "api-key.remove", "id": id}));
            }
            return fail(format!("初始化 HTTP 客户端失败：{e}"));
        }
    };

    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    let mut code = ExitCode::SUCCESS;

    for line in stdin.lock().lines() {
        let line = match line {
            Ok(l) => l,
            Err(e) => {
                eprintln!("zenpied mcp: 读取 stdin 失败：{e}");
                code = ExitCode::FAILURE;
                break;
            }
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: serde_json::Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err_line = serde_json::json!({
                    "jsonrpc": "2.0",
                    "id": serde_json::Value::Null,
                    "error": {"code": -32700, "message": format!("非法 JSON：{e}")},
                });
                let _ = writeln!(out, "{err_line}");
                let _ = out.flush();
                continue;
            }
        };
        let req_id = parsed.get("id").cloned();
        let resp = rt.block_on(async {
            client
                .post(&url)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(trimmed.to_string())
                .send()
                .await
        });
        match resp {
            Ok(r) if r.status() == reqwest::StatusCode::ACCEPTED => {}
            Ok(r) => {
                let status = r.status();
                let bytes = rt.block_on(r.bytes()).unwrap_or_default();
                if bytes.is_empty() {
                    continue;
                }
                if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                    if let Ok(compact) = serde_json::to_string(&v) {
                        let _ = writeln!(out, "{compact}");
                        let _ = out.flush();
                    }
                } else if let Some(id) = req_id {
                    let msg = String::from_utf8_lossy(&bytes);
                    let err_line = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {"code": -32603, "message": format!("HTTP {status}: {msg}")},
                    });
                    let _ = writeln!(out, "{err_line}");
                    let _ = out.flush();
                }
            }
            Err(e) => {
                if let Some(id) = req_id {
                    let err_line = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {"code": -32603, "message": format!("连接网关 /mcp 失败：{e}")},
                    });
                    let _ = writeln!(out, "{err_line}");
                    let _ = out.flush();
                } else {
                    eprintln!("zenpied mcp: 转发通知失败：{e}");
                }
            }
        }
    }

    if let Some(id) = ephemeral_id {
        let _ = ipc(home, serde_json::json!({"cmd": "api-key.remove", "id": id}));
    }
    code
}

/// 暂存并展示 Diff；给了 `--sha256` 且与暂存一致才落盘（CLI 等价于原生确认框）。
fn preview_then_apply(
    home: Option<&PathBuf>,
    id: &str,
    source: Option<&str>,
    sha256: Option<&str>,
) -> ExitCode {
    let diff = match ipc(
        home,
        serde_json::json!({"cmd": "plugins.preview", "id": id, "source": source}),
    ) {
        Ok(d) => d,
        Err(e) => return fail(e),
    };
    let Some(confirmed) = sha256 else {
        eprintln!("核对下面的权限 Diff 后，用 --sha256 <new_combined_sha256> 确认：");
        return print_json(&diff);
    };
    ipc_print(
        home,
        serde_json::json!({"cmd": "plugins.apply", "id": id, "sha256": confirmed}),
    )
}

fn serve(
    home: Option<&PathBuf>,
    inference_addr: std::net::SocketAddr,
    admin_addr: std::net::SocketAddr,
    headless: bool,
    zone: Option<String>,
    env_label: Option<String>,
    dev_allow_private_network: bool,
) -> ExitCode {
    let d = match dirs(home) {
        Ok(d) => d,
        Err(e) => return fail(e),
    };
    let _log_guard = zenpie_x::logging::init_file_logging(&d.logs, "zenpied-runtime", true);
    if !zenpie_x::ota::is_update_disabled()
        && let Ok(exe) = std::env::current_exe()
    {
        let _ = zenpie_x::ota::cleanup_stale_stages(&std::env::temp_dir());
        zenpie_x::ota::cleanup_previous_binaries(&d.data, std::slice::from_ref(&exe));
        match zenpie_x::ota::reconcile_pending_update(
            &d.data,
            env!("CARGO_PKG_VERSION"),
            |manifest_path, manifest| {
                // 保留本次 `zenpied serve` 的全部命令行参数（如 --home / 端口 / --headless），
                // 确保替换器重拉起时不会因缺少 `serve` 子命令直接退出
                let mut updated = manifest.clone();
                updated.relaunch_args = std::env::args().skip(1).collect();
                if let Ok(bytes) = serde_json::to_vec_pretty(&updated) {
                    let _ = zenpie_x::atomic_write(manifest_path, &bytes);
                }
                #[cfg(windows)]
                clear_std_handle_inheritance();
                let armed =
                    zenpie_x::ota::replace::arm_replacer(&d.data, manifest_path, &exe, true)?;
                armed.keep_until_exit();
                Ok(())
            },
        ) {
            zenpie_x::ota::PendingUpdate::Armed(_) => return ExitCode::SUCCESS,
            zenpie_x::ota::PendingUpdate::Applied(ver) => {
                tracing::info!(version = %ver, "zenpied 已完成 OTA 更新");
            }
            zenpie_x::ota::PendingUpdate::None => {}
        }
    }
    let mut opts = zenpied::gateway::GatewayOptions::local(d);
    opts.inference_addr = inference_addr;
    opts.admin_addr = admin_addr;
    opts.zone = zone;
    opts.env = env_label;
    if headless {
        opts.host_policy = HostPolicy::headless();
        opts.create_master_key = false;
    }
    if dev_allow_private_network {
        opts.http_policy = zenpie_host::wasm::HttpPolicy::permissive_for_tests();
    }
    opts.bootstrap_admin_key = std::env::var("ZENPIE_ADMIN_KEY")
        .ok()
        .filter(|k| !k.is_empty());
    runtime().block_on(async move {
        let running = match zenpied::gateway::start(opts).await {
            Ok(r) => r,
            Err(e) => {
                tracing::error!("zenpied 启动失败：{e}");
                return fail(e);
            }
        };
        // 机器可读的就绪行：daemonctl / e2e 读取实际端口与不可变节点身份
        println!(
            "{}",
            serde_json::json!({
                "event": "ready",
                "instance_id": running.shared.instance_id(),
                "inference": running.inference_addr.to_string(),
                "admin": running.admin_addr.to_string(),
            })
        );
        let _ = std::io::Write::flush(&mut std::io::stdout());
        let shared = std::sync::Arc::clone(&running.shared);
        tokio::spawn(async move {
            let _ = tokio::signal::ctrl_c().await;
            shared.request_shutdown();
        });
        running.wait().await;
        ExitCode::SUCCESS
    })
}

fn pack(dir: &std::path::Path, output: Option<PathBuf>) -> ExitCode {
    let (bytes, sha) = match zenpie_host::package::pack(dir) {
        Ok(r) => r,
        Err(e) => return fail(e),
    };
    let out = output.unwrap_or_else(|| {
        let m = std::fs::read_to_string(dir.join("plugin.toml"))
            .ok()
            .and_then(|t| zenpie_host::Manifest::parse(&t).ok());
        let name = m.map_or_else(
            || "plugin".to_string(),
            |m| format!("{}-{}", m.id, m.version),
        );
        PathBuf::from(format!("{name}.{}", zenpie_host::package::EXTENSION))
    });
    if let Err(e) = std::fs::write(&out, &bytes) {
        return fail(format!("写入 {} 失败：{e}", out.display()));
    }
    println!("{sha}  {}", out.display());
    ExitCode::SUCCESS
}

fn update_cli(home: Option<&PathBuf>, command: UpdateCommand) -> ExitCode {
    let make_cfg = |api_base: Option<String>, download_base: Option<String>| {
        let mut cfg = zenpie_x::ota::OtaConfig::official(
            zenpie_x::ota::AssetFamily::Daemon,
            env!("CARGO_PKG_VERSION"),
        );
        if let Some(api) = api_base {
            cfg.allow_http_for_tests = api.starts_with("http://");
            cfg.api_base = api;
        }
        if let Some(dl) = download_base {
            cfg.allow_http_for_tests |= dl.starts_with("http://");
            cfg.download_base = dl;
        }
        cfg
    };

    let net_cfg = dirs(home)
        .ok()
        .and_then(|d| zenpie_x::proxy::load_network_config(&d).ok())
        .unwrap_or_else(zenpie_x::proxy::load_default_network_config);
    let client = match zenpie_x::ota::http_client_with_network_config(&[], &net_cfg) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };

    match command {
        UpdateCommand::Check {
            json,
            api_base,
            download_base,
        } => {
            let cfg = make_cfg(api_base, download_base);
            let offer = match runtime().block_on(zenpie_x::ota::check_latest(&client, &cfg)) {
                Ok(o) => o,
                Err(e) => return fail(e),
            };
            if json {
                return print_json(&serde_json::json!({
                    "current_version": cfg.current_version,
                    "update_available": offer.is_some(),
                    "offer": offer,
                }));
            }
            match offer {
                Some(o) => println!(
                    "发现新版本 v{}（资产：{}，地址：{}）",
                    o.version, o.asset_name, o.download_url
                ),
                None => println!("当前已是最新版本（v{}）", cfg.current_version),
            }
            ExitCode::SUCCESS
        }
        UpdateCommand::Apply {
            yes,
            no_relaunch,
            api_base,
            download_base,
        } => {
            if api_base.is_none() && zenpie_x::ota::is_update_disabled() {
                return fail("当前处于开发环境或已设置 ZENPIE_NO_UPDATE=1，已跳过自更新");
            }
            let cfg = make_cfg(api_base, download_base);
            let d = match dirs(home) {
                Ok(d) => d,
                Err(e) => return fail(e),
            };
            let exe = match std::env::current_exe() {
                Ok(p) => p,
                Err(e) => return fail(format!("无法确定当前可执行文件路径：{e}")),
            };
            let Some(target_dir) = exe.parent().map(PathBuf::from) else {
                return fail("无法确定安装目录");
            };
            let offer = match runtime().block_on(zenpie_x::ota::check_latest(&client, &cfg)) {
                Ok(Some(o)) => o,
                Ok(None) => {
                    println!("当前已是最新版本（v{}）", cfg.current_version);
                    return ExitCode::SUCCESS;
                }
                Err(e) => return fail(e),
            };
            if !yes {
                println!(
                    "待更新版本：v{} -> v{}\n资产：{}\n校验文件：{}\n请附加 --yes 确认下载并原子替换。",
                    cfg.current_version, offer.version, offer.asset_name, offer.checksum_url
                );
                return ExitCode::SUCCESS;
            }
            if let Err(e) = zenpie_x::ota::replace::ensure_target_writable(&target_dir) {
                return fail(e);
            }
            let mut prepared = match runtime().block_on(zenpie_x::ota::download_and_stage(
                &client,
                &cfg,
                &offer,
                &d.data,
                &target_dir,
            )) {
                Ok(p) => p,
                Err(e) => return fail(e),
            };
            // 若本机 zenpied 正在运行，先记录其监听地址再经 IPC 排空停止并等待退出完成
            // （释放 Windows 映像锁与端口，04-cicd-ota.md §5.5.1）
            let prev_daemon =
                stop_running_daemon_and_wait(home, std::time::Duration::from_secs(15));
            let should_relaunch = !no_relaunch && prev_daemon.is_some();
            if let Some(prev) = prev_daemon
                && should_relaunch
            {
                let mut relaunch_args = Vec::new();
                if let Some(h) = home {
                    relaunch_args.push("--home".to_string());
                    relaunch_args.push(h.to_string_lossy().into_owned());
                }
                relaunch_args.push("serve".to_string());
                if let Some(addr) = prev.inference_addr {
                    relaunch_args.push("--inference-addr".to_string());
                    relaunch_args.push(addr);
                }
                if let Some(addr) = prev.admin_addr {
                    relaunch_args.push("--admin-addr".to_string());
                    relaunch_args.push(addr);
                }
                prepared.manifest.relaunch_args = relaunch_args;
                if let Ok(bytes) = serde_json::to_vec_pretty(&prepared.manifest)
                    && let Err(e) = zenpie_x::atomic_write(&prepared.manifest_path, &bytes)
                {
                    return fail(format!("更新 manifest 重启参数失败：{e}"));
                }
            }
            #[cfg(windows)]
            clear_std_handle_inheritance();
            match zenpie_x::ota::replace::arm_replacer(
                &d.data,
                &prepared.manifest_path,
                &exe,
                should_relaunch,
            ) {
                Ok(armed) => {
                    armed.keep_until_exit();
                    println!("已就绪更新至 v{}，正在完成原子替换…", prepared.version);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
    }
}

struct RunningDaemonAddresses {
    inference_addr: Option<String>,
    admin_addr: Option<String>,
}

/// 经本机 IPC 读取运行中 `zenpied` 的监听地址、下发 `stop` 排空并轮询等待 IPC 端点与回环端口完全释放。
/// 返回 `Some` 表示此前确有运行中的守护进程并已下发停机。
fn stop_running_daemon_and_wait(
    home: Option<&PathBuf>,
    deadline: std::time::Duration,
) -> Option<RunningDaemonAddresses> {
    let d = dirs(home).ok()?;
    let endpoint = zenpie_x::ipc::Endpoint::for_runtime(&d.runtime);
    let status = ipc(home, serde_json::json!({"cmd": "status"})).ok()?;
    let addrs = RunningDaemonAddresses {
        inference_addr: status
            .get("inference_addr")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        admin_addr: status
            .get("admin_addr")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    };
    let loopback_addrs: Vec<std::net::SocketAddr> = addrs
        .inference_addr
        .iter()
        .chain(addrs.admin_addr.iter())
        .filter_map(|raw| raw.trim().parse::<std::net::SocketAddr>().ok())
        .filter(|addr| addr.ip().is_loopback() && addr.port() != 0)
        .collect();
    let _ = ipc(home, serde_json::json!({"cmd": "stop"}));

    let rt = runtime();
    rt.block_on(async move {
        let started = tokio::time::Instant::now();
        while started.elapsed() < deadline {
            // 排空期间网关仍持有 IPC 端点并返回 `{"err":"zenpied 正在排空停止"}`；
            // 只有传输层本身不可达（端点已关闭）且回环端口可重新绑定，才算彻底退出。
            let ipc_alive = zenpie_x::ipc::call_with_timeout(
                &endpoint,
                br#"{"cmd":"status"}"#,
                std::time::Duration::from_secs(2),
            )
            .await
            .is_ok();
            let mut ports_busy = false;
            if !ipc_alive {
                for addr in &loopback_addrs {
                    match tokio::net::TcpListener::bind(*addr).await {
                        Ok(l) => drop(l),
                        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                            ports_busy = true;
                            break;
                        }
                        Err(_) => {}
                    }
                }
            }
            if !ipc_alive && !ports_busy {
                tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    });
    Some(addrs)
}

/// Windows 装弹脱离 OTA helper 或在 helper 内重拉起新版本前，清除自身标准句柄的 `HANDLE_FLAG_INHERIT`：
/// 当前进程仍可正常向 stdout/stderr 输出，但脱离的 helper 与重拉起的长驻 `zenpied serve` 不会继承
/// 调用方（如 `Command::output()` 或脚本管道）的写端句柄，杜绝 `zenpied update apply --yes` 退出后调用方永久挂起。
#[cfg(windows)]
#[allow(
    unsafe_code,
    reason = "Windows 下需调用 kernel32 GetStdHandle/SetHandleInformation 清除标准句柄继承位，避免脱离 OTA 子进程继承调用方管道"
)]
fn clear_std_handle_inheritance() {
    use std::ffi::c_void;

    const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
    const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
    const STD_ERROR_HANDLE: u32 = (-12i32) as u32;
    const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
    const INVALID_HANDLE_VALUE: *mut c_void = std::ptr::without_provenance_mut(usize::MAX);

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(n_std_handle: u32) -> *mut c_void;
        fn SetHandleInformation(h_object: *mut c_void, dw_mask: u32, dw_flags: u32) -> i32;
    }

    for kind in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
        let handle = unsafe { GetStdHandle(kind) };
        if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
            unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
        }
    }
}

fn main() -> ExitCode {
    // 04-cicd-ota.md §5.5.4 第 1 步：最早期拦截 --zenpie-apply-update，绝不触碰单实例锁或清理函数
    match zenpie_x::ota::replace::parse_apply_args_os(std::env::args_os()) {
        Ok(Some(apply)) => {
            #[cfg(windows)]
            clear_std_handle_inheritance();
            return match zenpie_x::ota::replace::run_apply_helper(&apply, cfg!(windows)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(e),
            };
        }
        Ok(None) => {}
        Err(e) => return fail(e),
    }

    let cli = Cli::parse();
    let home = cli.home.as_ref();
    match cli.command {
        Command::Version { json } => {
            let info = VersionInfo {
                name: "zenpied",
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
        } => serve(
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
        Command::Mcp { profile, api_key } => mcp_stdio(home, profile, api_key),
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
        Command::Plugins { command } => match command {
            PluginsCommand::List {
                plugins_dir: Some(plugins_dir),
                ledger,
                active,
                headless,
                json,
            } => plugins_list(plugins_dir, ledger, active, headless, json),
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
                    } => {
                        serde_json::json!({"cmd": "sources.add", "id": id, "repository": repository, "index_url": index_url})
                    }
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
            } => preview_dev_then_apply(home, &dir, sha256.as_deref()),
            PluginsCommand::Install {
                id: Some(id),
                source,
                sha256,
                ..
            } => preview_then_apply(home, &id, source.as_deref(), sha256.as_deref()),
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
            } => preview_then_apply(home, &id, None, sha256.as_deref()),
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
            PluginsCommand::Pack { dir, output } => pack(&dir, output),
        },
        Command::Peers { command } => ipc_print(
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
                PeersCommand::Remove { id } => {
                    serde_json::json!({"cmd": "peers.remove", "id": id})
                }
                PeersCommand::Probe { id } => {
                    serde_json::json!({"cmd": "peers.probe", "id": id})
                }
            },
        ),
        Command::Sync { command } => match command {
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
            SyncCommand::Status { .. } => {
                ipc_print(home, serde_json::json!({"cmd": "sync.status"}))
            }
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
        },
        Command::Update { command } => update_cli(home, command),
        Command::SafeMode { state_dir, command } => safe_mode(state_dir, command),
    }
}
