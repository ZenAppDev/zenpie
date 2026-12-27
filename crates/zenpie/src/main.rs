#![cfg_attr(
    all(target_os = "windows", feature = "gui", not(test)),
    windows_subsystem = "windows"
)]

#[cfg(all(windows, target_env = "msvc"))]
extern crate vc_ltl as _;

mod cli;
#[cfg(feature = "gui")]
mod desktop;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use mimalloc::MiMalloc;

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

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

#[cfg(feature = "gui")]
pub(crate) use cli::args::CliArgs as Cli;
use cli::args::{ParseOutcome, parse_cli};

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
    cli::process_memory::configure_allocator();
    match zenpie_x::ota::replace::parse_apply_args_os(std::env::args_os()) {
        Ok(Some(apply)) => {
            #[cfg(windows)]
            win_console::clear_std_handle_inheritance();
            let mut sink = Vec::new();
            let _ = std::io::Read::read_to_end(&mut std::io::stdin(), &mut sink);
            cli::serve_ota::quiesce_all_for_apply(&apply);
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
                    if let Ok(exe) = std::env::current_exe() {
                        let helper = zenpie_x::ota::resolve_tray_helper_exe(&exe);
                        if helper != exe
                            && zenpie_x::process::spawn_detached_and_reap(&helper, |cmd| {
                                cmd.arg("--tray");
                                cmd.env_remove("ZENPIE_GUI");
                            })
                            .is_ok()
                        {
                            return ExitCode::SUCCESS;
                        }
                    }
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

    let parsed = match parse_cli(&raw_args) {
        Ok(ParseOutcome::Parsed(c)) => *c,
        Ok(ParseOutcome::Help(text)) => {
            attach_console_for_cli();
            print!("{text}");
            return ExitCode::SUCCESS;
        }
        Ok(ParseOutcome::Version) => {
            attach_console_for_cli();
            println!("zenpie {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            attach_console_for_cli();
            eprintln!("zenpie: {err}");
            return ExitCode::from(2);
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
            #[cfg(target_os = "macos")]
            if let Ok(exe) = std::env::current_exe() {
                let helper = zenpie_x::ota::resolve_tray_helper_exe(&exe);
                if helper != exe
                    && zenpie_x::process::spawn_detached_and_reap(&helper, |cmd| {
                        cmd.arg("--tray");
                        if let Some(ref home) = parsed.home {
                            cmd.arg("--home").arg(home);
                        }
                        cmd.env_remove("ZENPIE_GUI");
                    })
                    .is_ok()
                {
                    return ExitCode::SUCCESS;
                }
            }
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
            print!(
                "zenpie {}\nUse --help for usage.\n",
                env!("CARGO_PKG_VERSION")
            );
            ExitCode::SUCCESS
        }
    }
}
