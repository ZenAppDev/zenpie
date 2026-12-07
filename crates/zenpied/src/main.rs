//! zenpied 命令行入口。
//!
//! M0 阶段只落地 §2.1 里最基础、且不依赖加载器的部分：`version [--json]`。
//! 其余子命令先按「明确报未实现」占位，避免用户误以为功能可用。

use std::process::ExitCode;

use clap::{Parser, Subcommand};
use serde::Serialize;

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
    /// 启动网关（尚未实现）。
    Serve,
}

#[derive(Debug, Serialize)]
struct VersionInfo {
    name: &'static str,
    version: &'static str,
    /// 当前阶段：M0 只有命令行骨架，加载器与网关双平面尚未接入。
    stage: &'static str,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match cli.command {
        Command::Version { json } => {
            let info = VersionInfo {
                name: "zenpied",
                version: env!("CARGO_PKG_VERSION"),
                stage: "m0-skeleton",
            };
            if json {
                // serde_json 的输出不会失败（字段全是 &str），失败即属程序缺陷。
                println!(
                    "{}",
                    serde_json::to_string(&info).expect("版本信息序列化失败")
                );
            } else {
                println!("{} {}", info.name, info.version);
            }
            ExitCode::SUCCESS
        }
        Command::Serve => {
            eprintln!("zenpied serve 尚未实现，见 docs/architecture/01-architecture.md §10 M1");
            ExitCode::FAILURE
        }
    }
}
