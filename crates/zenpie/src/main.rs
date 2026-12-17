//! ZenPie 统一可执行入口（单二进制多模式：默认 CLI/无头网关，`--gui` 启动桌面壳并自动拉起本地网关）。
//!
//! ```text
//! zenpie serve [--inference-addr 127.0.0.1:3625] [--admin-addr 127.0.0.1:3626] [--headless]
//! zenpie stop | status | mcp | plugins ... | peers ... | sync ... | update ... | safe-mode ...
//! zenpie --gui [--minimized] [--demo] [--page ...] [--theme light|dark] [--drawer] [--size WxH]
//! ```
//!
//! - Windows 默认构建（启用 `gui` feature）使用 `WINDOWS_GUI` 子系统，避免快捷方式、自启、双击或
//!   OTA 重拉起时弹出黑色控制台窗口；从终端调用 CLI 命令或查询参数时挂接父终端并保留已重定向的
//!   标准句柄（`zenpie mcp` 严禁挂接控制台以保证 stdio JSON-RPC 管道纯净）。
//! - `--no-default-features` 无头构建（Linux / Docker 官方发行版）零 CPUI/winit/X11/Wayland
//!   依赖，Windows 下使用原生 `console` 子系统。

#![cfg_attr(
    all(target_os = "windows", feature = "gui", not(test)),
    windows_subsystem = "windows"
)]

#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(all(windows, target_env = "msvc"))]
extern crate vc_ltl as _;

mod cli;
#[cfg(feature = "gui")]
mod gui;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::{CommandFactory, Parser};

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Windows 下需调用 kernel32 AttachConsole/GetStdHandle/SetStdHandle/GetFileType/SetHandleInformation 实现父终端挂接、Explorer 双击识别与 OTA 句柄继承清理（04-cicd-ota.md §5.5.4）"
)]
pub(crate) mod win_console {
    use std::ffi::c_void;

    #[cfg(feature = "gui")]
    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
    const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
    const STD_ERROR_HANDLE: u32 = (-12i32) as u32;
    #[cfg(feature = "gui")]
    const FILE_TYPE_UNKNOWN: u32 = 0x0000;
    const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
    const INVALID_HANDLE_VALUE: *mut c_void = std::ptr::without_provenance_mut(usize::MAX);

    #[link(name = "kernel32")]
    unsafe extern "system" {
        #[cfg(feature = "gui")]
        fn AttachConsole(dw_process_id: u32) -> i32;
        fn GetStdHandle(n_std_handle: u32) -> *mut c_void;
        #[cfg(feature = "gui")]
        fn SetStdHandle(n_std_handle: u32, h_handle: *mut c_void) -> i32;
        #[cfg(feature = "gui")]
        fn GetFileType(h_file: *mut c_void) -> u32;
        fn SetHandleInformation(h_object: *mut c_void, dw_mask: u32, dw_flags: u32) -> i32;
    }

    /// 清除标准句柄的 `HANDLE_FLAG_INHERIT`，防止脱离 OTA helper 或重拉起进程继承调用方管道导致挂起。
    pub(crate) fn clear_std_handle_inheritance() {
        for kind in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            let handle = unsafe { GetStdHandle(kind) };
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
            }
        }
    }

    #[cfg(feature = "gui")]
    fn valid_std_handle(kind: u32) -> Option<*mut c_void> {
        let handle = unsafe { GetStdHandle(kind) };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return None;
        }
        if unsafe { GetFileType(handle) } == FILE_TYPE_UNKNOWN {
            return None;
        }
        Some(handle)
    }

    /// 尝试挂接父进程控制台以便 CLI 参数输出可见，同时完整保留已被管道或文件重定向的标准句柄。
    /// 双击或无终端拉起时静默返回，绝不创建新的黑色控制台窗口。
    #[cfg(feature = "gui")]
    pub(crate) fn attach_parent_console() {
        let saved_in = valid_std_handle(STD_INPUT_HANDLE);
        let saved_out = valid_std_handle(STD_OUTPUT_HANDLE);
        let saved_err = valid_std_handle(STD_ERROR_HANDLE);

        // stdout 与 stderr 均已重定向（例如 Command::output() 或 shell 管道/文件重定向）时无需挂接控制台
        if saved_out.is_some() && saved_err.is_some() {
            return;
        }

        if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } != 0 {
            if let Some(h) = saved_in {
                unsafe { SetStdHandle(STD_INPUT_HANDLE, h) };
            }
            if let Some(h) = saved_out {
                unsafe { SetStdHandle(STD_OUTPUT_HANDLE, h) };
            }
            if let Some(h) = saved_err {
                unsafe { SetStdHandle(STD_ERROR_HANDLE, h) };
            }
        }
    }

    /// 无头构建在 Windows 上已是原生 `console` 子系统，无需挂接父终端。
    #[cfg(not(feature = "gui"))]
    pub(crate) fn attach_parent_console() {}

    /// 识别 Windows Explorer 双击启动：
    /// 仅当零命令行参数、无任何重定向标准句柄且父进程无控制台时返回 `true`（启动桌面 GUI）；
    /// 若父进程拥有控制台（cmd/PowerShell/Windows Terminal）则顺势挂接并返回 `false`（打印 CLI 帮助）。
    #[cfg(feature = "gui")]
    pub(crate) fn probe_explorer_launch_or_attach_console() -> bool {
        let saved_in = valid_std_handle(STD_INPUT_HANDLE);
        let saved_out = valid_std_handle(STD_OUTPUT_HANDLE);
        let saved_err = valid_std_handle(STD_ERROR_HANDLE);
        if saved_in.is_some() || saved_out.is_some() || saved_err.is_some() {
            if !(saved_out.is_some() && saved_err.is_some()) {
                attach_parent_console();
            }
            return false;
        }
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) == 0 }
    }
}

/// ZenPie 统一命令行入口：默认命令行模式，`--gui` 启动桌面应用。
#[derive(Debug, Parser)]
#[command(
    name = "zenpie",
    version,
    about = "ZenPie：AI 模型与工具统一管理（默认命令行模式，--gui 启动桌面应用）",
    long_about = None
)]
struct Cli {
    /// 数据与配置目录（默认 ~/.zenpie）。
    #[arg(long, global = true, env = "ZENPIE_HOME")]
    home: Option<PathBuf>,

    /// 启动桌面应用并自动运行本地服务。
    #[arg(long)]
    gui: bool,

    /// 配合 --gui 启动到系统托盘（不弹出主窗口，后台运行本地服务）。
    #[arg(long, requires = "gui")]
    minimized: bool,

    /// 配合 --gui 使用内置演示数据（不连接本地服务）。
    #[arg(long, requires = "gui")]
    demo: bool,

    /// 桌面应用初始页面（overview|models|agents|mcp|skills|plugins|usage|settings）。
    #[arg(long, requires = "gui", value_name = "PAGE")]
    page: Option<String>,

    /// 桌面应用初始主题（light|dark）。
    #[arg(long, requires = "gui", value_name = "light|dark")]
    theme: Option<String>,

    /// 启动桌面应用时展开侧边抽屉。
    #[arg(long, requires = "gui")]
    drawer: bool,

    /// 桌面应用初始窗口尺寸（如 1400x880）。
    #[arg(long, requires = "gui", value_name = "WxH")]
    size: Option<String>,

    /// 桌面应用渲染指定毫秒后自动退出（用于窗口冒烟测试与截图）。
    #[arg(long, requires = "gui", value_name = "MS")]
    exit_after_ms: Option<u64>,

    #[command(subcommand)]
    command: Option<cli::Command>,
}

/// 解析 `ZENPIE_GUI` 环境变量三态：`Some(true)` 强制 GUI，`Some(false)` 强制 CLI，`None` 未设置。
fn parse_gui_env_override(raw: Option<&str>) -> Option<bool> {
    let v = raw?.trim().to_ascii_lowercase();
    if v.is_empty() {
        return None;
    }
    match v.as_str() {
        "1" | "true" | "yes" | "on" => Some(true),
        "0" | "false" | "no" | "off" => Some(false),
        _ => None,
    }
}

/// 过滤 macOS LaunchServices 注入的 `-psn_*` 进程序列号参数。
fn filter_platform_args<I>(args: I) -> Vec<OsString>
where
    I: IntoIterator<Item = OsString>,
{
    let mut out = Vec::new();
    for (idx, arg) in args.into_iter().enumerate() {
        if idx > 0
            && cfg!(target_os = "macos")
            && arg.to_str().is_some_and(|s| s.starts_with("-psn_"))
        {
            continue;
        }
        out.push(arg);
    }
    out
}

fn attach_console_for_cli() {
    #[cfg(windows)]
    win_console::attach_parent_console();
}

/// 在任何后台线程启动前，为 Unix 桌面启动器（如 macOS `ZenPie.app` / LaunchAgent）补齐缺失的标准 `PATH` 目录。
///
/// 纯静态零子进程：只把磁盘上真实存在且尚未包含的标准目录（Homebrew、`/etc/paths.d/*`、常见用户与版本管理器目录）
/// 追加到现有 `PATH` 末尾，绝不覆盖用户终端原有优先级。
#[cfg(unix)]
#[expect(
    unsafe_code,
    reason = "在主线程尚未派生工作线程时补齐桌面启动器缺失的标准 PATH，确保 Agent 探测与本地 stdio MCP 子进程可用"
)]
pub(crate) fn apply_standard_unix_path_env() {
    if let Some(augmented) = zenpie_x::process::augment_unix_path_env_for_current_user() {
        // SAFETY: called on the main thread before spawning worker threads or tokio runtimes.
        unsafe { std::env::set_var("PATH", augmented) };
    }
}

#[cfg(not(unix))]
pub(crate) fn apply_standard_unix_path_env() {}

fn detect_implicit_gui() -> bool {
    #[cfg(all(windows, feature = "gui"))]
    {
        win_console::probe_explorer_launch_or_attach_console()
    }
    #[cfg(not(all(windows, feature = "gui")))]
    {
        false
    }
}

fn parse_agent_fast_path(
    raw_args: &[OsString],
) -> Option<(Option<PathBuf>, cli::agent::AgentCommand)> {
    let mut idx = 1usize;
    let mut home: Option<PathBuf> = None;

    while let Some(arg) = raw_args.get(idx) {
        if arg == "--home" {
            let val = raw_args.get(idx + 1)?;
            home = Some(PathBuf::from(val));
            idx += 2;
            continue;
        }
        if let Some(s) = arg.to_str()
            && let Some(val) = s.strip_prefix("--home=")
        {
            home = Some(PathBuf::from(val));
            idx += 1;
            continue;
        }
        break;
    }

    if raw_args.get(idx)?.to_str()? != "agent" {
        return None;
    }
    let sub = raw_args.get(idx + 1)?.to_str()?;
    match sub {
        "run" => {
            let id = raw_args.get(idx + 2)?.to_str()?;
            if id.is_empty() || id == "-h" || id == "--help" {
                return None;
            }
            let args = raw_args.get(idx + 3..).unwrap_or(&[]).to_vec();
            Some((
                home,
                cli::agent::AgentCommand::Run {
                    id: id.to_string(),
                    args,
                },
            ))
        }
        "env" => {
            if raw_args.len() != idx + 3 {
                return None;
            }
            let id = raw_args.get(idx + 2)?.to_str()?;
            if id.is_empty() || id.starts_with('-') {
                return None;
            }
            Some((home, cli::agent::AgentCommand::Env { id: id.to_string() }))
        }
        _ => None,
    }
}

fn main() -> ExitCode {
    // docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节：最早期拦截 --zenpie-apply-update，绝不触碰单实例锁或清理函数
    match zenpie_x::ota::replace::parse_apply_args_os(std::env::args_os()) {
        Ok(Some(apply)) => {
            #[cfg(windows)]
            win_console::clear_std_handle_inheritance();
            // Windows 下先等待父进程 stdin 管道 EOF（抗 PID 复用屏障），再在重启前兜底停止残留本地服务
            if cfg!(windows) {
                let mut sink = Vec::new();
                let _ = std::io::Read::read_to_end(&mut std::io::stdin(), &mut sink);
            }
            if apply.relaunch {
                cli::drain_daemon_for_manifest(&apply.manifest);
            }
            return match zenpie_x::ota::replace::run_apply_helper(&apply, false) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("zenpie: {e}");
                    ExitCode::FAILURE
                }
            };
        }
        Ok(None) => {}
        Err(e) => {
            attach_console_for_cli();
            eprintln!("zenpie: {e}");
            return ExitCode::FAILURE;
        }
    }

    let raw_args = filter_platform_args(std::env::args_os());

    // 超快同步路径：在构建 clap 命令树、Tokio 运行时或 GUI 之前直接拦截 `zenpie [--home <dir>] agent run|env`，
    // 保证 `<id>` 之后的全部参数（含 `--help`、`--home`、`--gui` 等）零改写透传给目标 Agent。
    if let Some((home, command)) = parse_agent_fast_path(&raw_args) {
        attach_console_for_cli();
        return cli::agent::run_agent_command(home.as_ref(), command);
    }

    // 零参数隐式 GUI 入口：
    // 1. macOS `ZenPie.app/Contents/Info.plist` 通过 `LSEnvironment` 注入 `ZENPIE_GUI=1`；
    // 2. Windows GUI 构建在 Explorer 双击启动时无命令行参数、无父终端且无重定向管道。
    if raw_args.len() <= 1 {
        let gui_env = parse_gui_env_override(std::env::var("ZENPIE_GUI").ok().as_deref());
        let implicit_gui = gui_env.unwrap_or_else(detect_implicit_gui);
        if implicit_gui {
            #[cfg(feature = "gui")]
            {
                return gui::run_gui(None, gui::GuiArgs::default());
            }
            #[cfg(not(feature = "gui"))]
            {
                eprintln!(
                    "zenpie: 当前为服务器无界面版本（--no-default-features），未包含桌面 GUI；请运行 `zenpie serve` 启动服务，或在 Windows / macOS 下载桌面版。"
                );
                return ExitCode::FAILURE;
            }
        }
    }

    let parsed = match Cli::try_parse_from(&raw_args) {
        Ok(c) => c,
        Err(err) => {
            attach_console_for_cli();
            let _ = err.print();
            return ExitCode::from(err.exit_code() as u8);
        }
    };

    if parsed.gui {
        if parsed.command.is_some() {
            attach_console_for_cli();
            eprintln!("zenpie: `--gui` 不能与命令行子命令同时使用");
            return ExitCode::FAILURE;
        }
        #[cfg(feature = "gui")]
        {
            let gui_args = match gui::GuiArgs::from_cli(
                parsed.page.as_deref(),
                parsed.theme.as_deref(),
                parsed.drawer,
                parsed.size.as_deref(),
                parsed.exit_after_ms,
                parsed.demo,
                parsed.minimized,
            ) {
                Ok(a) => a,
                Err(e) => {
                    attach_console_for_cli();
                    eprintln!("zenpie: {e}");
                    return ExitCode::FAILURE;
                }
            };
            return gui::run_gui(parsed.home, gui_args);
        }
        #[cfg(not(feature = "gui"))]
        {
            attach_console_for_cli();
            eprintln!(
                "zenpie: 当前为服务器无界面版本（--no-default-features），未包含桌面 GUI；请运行 `zenpie serve` 启动服务，或在 Windows / macOS 下载桌面版。"
            );
            return ExitCode::FAILURE;
        }
    }

    match parsed.command {
        Some(cli::Command::Agent { command }) => {
            // 超快同步路径：在创建任何 Tokio 运行时或 GUI 之前直接执行 Agent 启动包装器。
            attach_console_for_cli();
            cli::agent::run_agent_command(parsed.home.as_ref(), command)
        }
        Some(cmd) => {
            // `zenpie mcp` 使用纯净 stdio JSON-RPC 管道，严禁挂接父控制台
            if !matches!(cmd, cli::Command::Mcp { .. }) {
                attach_console_for_cli();
            }
            cli::run_command(parsed.home.as_ref(), cmd)
        }
        None => {
            attach_console_for_cli();
            let mut cmd = Cli::command();
            let _ = cmd.print_help();
            println!();
            ExitCode::SUCCESS
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gui_env_override_tri_state() {
        assert_eq!(parse_gui_env_override(Some("1")), Some(true));
        assert_eq!(parse_gui_env_override(Some("true")), Some(true));
        assert_eq!(parse_gui_env_override(Some("YES")), Some(true));
        assert_eq!(parse_gui_env_override(Some("0")), Some(false));
        assert_eq!(parse_gui_env_override(Some("false")), Some(false));
        assert_eq!(parse_gui_env_override(Some("")), None);
        assert_eq!(parse_gui_env_override(None), None);
    }

    #[test]
    fn cli_rejects_gui_only_flags_without_gui() {
        assert!(Cli::try_parse_from(["zenpie", "--minimized"]).is_err());
        assert!(Cli::try_parse_from(["zenpie", "--demo"]).is_err());
        assert!(Cli::try_parse_from(["zenpie", "--page", "overview"]).is_err());
        assert!(Cli::try_parse_from(["zenpie", "--theme", "dark"]).is_err());

        let ok = Cli::try_parse_from([
            "zenpie",
            "--gui",
            "--minimized",
            "--demo",
            "--drawer",
            "--theme",
            "dark",
            "--size",
            "1240x800",
            "--exit-after-ms",
            "500",
        ])
        .expect("valid gui flags");
        assert!(ok.gui);
        assert!(ok.minimized);
        assert!(ok.demo);
        assert!(ok.drawer);
        assert_eq!(ok.theme.as_deref(), Some("dark"));
        assert_eq!(ok.size.as_deref(), Some("1240x800"));
        assert_eq!(ok.exit_after_ms, Some(500));
    }

    #[test]
    fn cli_parses_default_subcommands_and_global_home() {
        let serve = Cli::try_parse_from([
            "zenpie",
            "--home",
            "/tmp/zp",
            "serve",
            "--inference-addr",
            "127.0.0.1:0",
            "--admin-addr",
            "127.0.0.1:0",
            "--headless",
        ])
        .expect("parse serve");
        assert!(!serve.gui);
        assert_eq!(serve.home, Some(PathBuf::from("/tmp/zp")));
        assert!(matches!(serve.command, Some(cli::Command::Serve { .. })));

        let bare = Cli::try_parse_from(["zenpie"]).expect("parse bare");
        assert!(!bare.gui);
        assert!(bare.command.is_none());
    }

    #[test]
    fn cli_parses_agent_run_passthrough_flags_including_help_and_env() {
        let run = Cli::try_parse_from([
            "zenpie", "--home", "/tmp/zp", "agent", "run", "acme", "--help", "-V", "--model",
            "custom", "-p", "hi",
        ])
        .expect("parse agent run with flags");
        assert_eq!(run.home, Some(PathBuf::from("/tmp/zp")));
        match run.command {
            Some(cli::Command::Agent {
                command: cli::agent::AgentCommand::Run { id, args },
            }) => {
                assert_eq!(id, "acme");
                assert_eq!(
                    args,
                    vec![
                        OsString::from("--help"),
                        OsString::from("-V"),
                        OsString::from("--model"),
                        OsString::from("custom"),
                        OsString::from("-p"),
                        OsString::from("hi"),
                    ]
                );
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let env_cmd = Cli::try_parse_from(["zenpie", "agent", "env", "acme"]).expect("parse env");
        assert!(matches!(
            env_cmd.command,
            Some(cli::Command::Agent {
                command: cli::agent::AgentCommand::Env { id }
            }) if id == "acme"
        ));

        let with_agent_home_flag = parse_agent_fast_path(&[
            OsString::from("zenpie"),
            OsString::from("agent"),
            OsString::from("run"),
            OsString::from("acme"),
            OsString::from("--home"),
            OsString::from("/agent/flag"),
            OsString::from("--help"),
            OsString::from("-p"),
            OsString::from("hi"),
        ])
        .expect("fast path parses agent run with trailing --home");
        assert_eq!(with_agent_home_flag.0, None);
        match with_agent_home_flag.1 {
            cli::agent::AgentCommand::Run { id, args } => {
                assert_eq!(id, "acme");
                assert_eq!(
                    args,
                    vec![
                        OsString::from("--home"),
                        OsString::from("/agent/flag"),
                        OsString::from("--help"),
                        OsString::from("-p"),
                        OsString::from("hi"),
                    ]
                );
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let with_leading_home = parse_agent_fast_path(&[
            OsString::from("zenpie"),
            OsString::from("--home=/tmp/zp"),
            OsString::from("agent"),
            OsString::from("env"),
            OsString::from("acme"),
        ])
        .expect("fast path parses leading --home=");
        assert_eq!(with_leading_home.0, Some(PathBuf::from("/tmp/zp")));
        assert!(matches!(
            with_leading_home.1,
            cli::agent::AgentCommand::Env { id } if id == "acme"
        ));
    }
}
