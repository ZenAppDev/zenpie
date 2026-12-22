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
mod desktop;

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

    #[cfg(feature = "gui")]
    pub(crate) fn attach_parent_console() {
        let saved_in = valid_std_handle(STD_INPUT_HANDLE);
        let saved_out = valid_std_handle(STD_OUTPUT_HANDLE);
        let saved_err = valid_std_handle(STD_ERROR_HANDLE);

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

    #[cfg(not(feature = "gui"))]
    pub(crate) fn attach_parent_console() {}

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

#[derive(Debug, Parser)]
#[command(
    name = "zenpie",
    version,
    about = "ZenPie：AI 模型与工具统一管理（默认命令行模式，--tray 独立托盘，--gui 主界面，serve 无头网关）",
    long_about = None
)]
struct Cli {
    #[arg(long, global = true, env = "ZENPIE_HOME")]
    home: Option<PathBuf>,

    #[arg(long, conflicts_with = "tray")]
    gui: bool,

    #[arg(long, conflicts_with = "gui")]
    tray: bool,

    #[arg(long, requires = "gui")]
    demo: bool,

    #[arg(long, requires = "gui", value_name = "AGENT_ID")]
    agent: Option<String>,

    #[arg(long, requires = "gui", value_name = "TRACE_ID")]
    trace: Option<String>,

    #[arg(long, requires = "gui", value_name = "PAGE")]
    page: Option<String>,

    #[arg(long, requires = "gui", value_name = "light|dark")]
    theme: Option<String>,

    #[arg(long, requires = "gui")]
    drawer: bool,

    #[arg(long, requires = "gui", value_name = "WxH")]
    size: Option<String>,

    #[arg(long, requires = "gui", value_name = "MS")]
    exit_after_ms: Option<u64>,

    #[command(subcommand)]
    command: Option<cli::Command>,
}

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

#[cfg(unix)]
#[expect(
    unsafe_code,
    reason = "在主线程尚未派生工作线程时补齐桌面启动器缺失的标准 PATH，确保 Agent 探测与本地 stdio MCP 子进程可用"
)]
pub(crate) fn apply_standard_unix_path_env() {
    if let Some(augmented) = zenpie_x::process::augment_unix_path_env_for_current_user() {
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
    match zenpie_x::ota::replace::parse_apply_args_os(std::env::args_os()) {
        Ok(Some(apply)) => {
            #[cfg(windows)]
            win_console::clear_std_handle_inheritance();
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

    if let Some((home, command)) = parse_agent_fast_path(&raw_args) {
        attach_console_for_cli();
        return cli::agent::run_agent_command(home.as_ref(), command);
    }

    if raw_args.len() <= 1 {
        let gui_env = parse_gui_env_override(std::env::var("ZENPIE_GUI").ok().as_deref());
        let implicit_gui = gui_env.unwrap_or_else(detect_implicit_gui);
        if implicit_gui {
            #[cfg(feature = "gui")]
            {
                #[cfg(target_os = "macos")]
                if desktop::launched_as_login_item() {
                    return desktop::run_tray(None);
                }
                return desktop::run_gui(None, desktop::GuiArgs::default());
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

    #[cfg(not(feature = "gui"))]
    let _ = (
        &parsed.demo,
        &parsed.agent,
        &parsed.trace,
        &parsed.page,
        &parsed.theme,
        parsed.drawer,
        &parsed.size,
        parsed.exit_after_ms,
    );

    if parsed.tray {
        if parsed.command.is_some() {
            attach_console_for_cli();
            eprintln!("zenpie: `--tray` 不能与命令行子命令同时使用");
            return ExitCode::FAILURE;
        }
        #[cfg(feature = "gui")]
        {
            return desktop::run_tray(parsed.home);
        }
        #[cfg(not(feature = "gui"))]
        {
            attach_console_for_cli();
            eprintln!(
                "zenpie: 当前为服务器无界面版本（--no-default-features），未包含桌面托盘；请运行 `zenpie serve` 启动服务，或在 Windows / macOS 下载桌面版。"
            );
            return ExitCode::FAILURE;
        }
    }

    if parsed.gui {
        if parsed.command.is_some() {
            attach_console_for_cli();
            eprintln!("zenpie: `--gui` 不能与命令行子命令同时使用");
            return ExitCode::FAILURE;
        }
        #[cfg(feature = "gui")]
        {
            let gui_args = match desktop::GuiArgs::from_cli(&parsed) {
                Ok(a) => a,
                Err(e) => {
                    attach_console_for_cli();
                    eprintln!("zenpie: {e}");
                    return ExitCode::FAILURE;
                }
            };
            return desktop::run_gui(parsed.home, gui_args);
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
            attach_console_for_cli();
            cli::agent::run_agent_command(parsed.home.as_ref(), command)
        }
        Some(cmd) => {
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
        assert!(Cli::try_parse_from(["zenpie", "--demo"]).is_err());
        assert!(Cli::try_parse_from(["zenpie", "--page", "overview"]).is_err());
        assert!(Cli::try_parse_from(["zenpie", "--theme", "dark"]).is_err());
        assert!(Cli::try_parse_from(["zenpie", "--agent", "a"]).is_err());
        assert!(Cli::try_parse_from(["zenpie", "--trace", "t"]).is_err());
        assert!(Cli::try_parse_from(["zenpie", "--tray", "--gui"]).is_err());

        let ok = Cli::try_parse_from([
            "zenpie",
            "--gui",
            "--demo",
            "--drawer",
            "--theme",
            "dark",
            "--size",
            "1240x800",
            "--exit-after-ms",
            "500",
            "--agent",
            "agent-x",
            "--trace",
            "trace-1",
        ])
        .expect("valid gui flags");
        assert!(ok.gui);
        assert!(!ok.tray);
        assert!(ok.demo);
        assert!(ok.drawer);
        assert_eq!(ok.theme.as_deref(), Some("dark"));
        assert_eq!(ok.size.as_deref(), Some("1240x800"));
        assert_eq!(ok.exit_after_ms, Some(500));
        assert_eq!(ok.agent.as_deref(), Some("agent-x"));
        assert_eq!(ok.trace.as_deref(), Some("trace-1"));

        let tray = Cli::try_parse_from(["zenpie", "--tray"]).expect("valid tray flag");
        assert!(tray.tray);
        assert!(!tray.gui);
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
        assert!(!serve.tray);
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
