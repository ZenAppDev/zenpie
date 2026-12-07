//! zenpied 命令行入口（01-architecture.md §2.1）。
//!
//! M0 落地不依赖网关双平面的部分：
//!
//! - `version [--json]`；
//! - `plugins list`：对插件目录跑 Stage 0–2（零代码执行），列出每个插件的判定；
//! - `safe-mode status|clear`、`safe-mode release <id>`：Stage 7 安全模式与隔离的修复入口。
//!
//! 按 §2.1，这些子命令最终应经平台安全 IPC 委托运行中的 `zenpied` 执行（数据目录唯一写入者）；
//! M0 还没有常驻进程，直接读写 `--state-dir` / `--plugins-dir`。`serve` 随 M1 落地。

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::ExitCode;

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
    /// 启动网关（M1 落地）。
    Serve,
    /// 插件管理。
    Plugins {
        #[command(subcommand)]
        command: PluginsCommand,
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
enum PluginsCommand {
    /// 对插件目录跑 Stage 0–2 并列出判定（不执行任何插件代码）。
    List {
        /// 插件根目录。
        #[arg(long, env = "ZENPIE_PLUGINS_DIR")]
        plugins_dir: PathBuf,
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

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Version { json } => {
            let info = VersionInfo {
                name: "zenpied",
                version: env!("CARGO_PKG_VERSION"),
                stage: "m0-loader",
            };
            if json {
                print_json(&info)
            } else {
                println!("{} {}", info.name, info.version);
                ExitCode::SUCCESS
            }
        }
        Command::Serve => fail("serve 尚未实现，见 docs/architecture/01-architecture.md §10 M1"),
        Command::Plugins {
            command:
                PluginsCommand::List {
                    plugins_dir,
                    ledger,
                    active,
                    headless,
                    json,
                },
        } => plugins_list(plugins_dir, ledger, active, headless, json),
        Command::SafeMode { state_dir, command } => safe_mode(state_dir, command),
    }
}
