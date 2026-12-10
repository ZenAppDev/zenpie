//! `zenpie-preview` 命令行入口。

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use zenpie_preview::{PreviewError, Result, preview_plugin_dir};

/// ZenPie 插件声明式界面离线预览与校验工具。
#[derive(Debug, Parser)]
#[command(name = "zenpie-preview", version, about)]
struct Cli {
    /// 插件目录路径（需包含 `plugin.toml`）。
    plugin_dir: PathBuf,
    /// 可选声明式界面 JSON 路径（默认读取 `<plugin_dir>/ui.json` 或生成基础预览）。
    #[arg(long)]
    decl: Option<PathBuf>,
    /// 以结构化 JSON 格式输出校验报告。
    #[arg(long)]
    json: bool,
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let report = preview_plugin_dir(&cli.plugin_dir, cli.decl.as_deref())?;
    if cli.json {
        let json = serde_json::to_string_pretty(&report).map_err(|source| PreviewError::Json {
            context: "序列化校验报告失败".into(),
            source,
        })?;
        println!("{json}");
    } else {
        println!("{}", report.rendered_tree);
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}
