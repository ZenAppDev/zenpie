//! ZenPie Desktop 入口。
//!
//! M0 只提供命令行自检入口；gpui 主骨架与 4 套页面模板按 02-layout.md 在后续落地。

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => {
            println!("zenpie-desktop {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("ZenPie Desktop 尚未实现，见 docs/architecture/01-architecture.md §10 M0/M2");
            ExitCode::FAILURE
        }
    }
}
