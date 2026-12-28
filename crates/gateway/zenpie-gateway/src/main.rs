#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

#[cfg(all(windows, target_env = "msvc"))]
extern crate vc_ltl as _;

mod cli;
mod gateway;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use mimalloc::MiMalloc;

use cli::args::{ParseOutcome, parse_cli};

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "Windows CLI parent console attachment and OTA handle inheritance cleanup require kernel32"
)]
pub(crate) mod win_console {
    use std::ffi::c_void;

    const ATTACH_PARENT_PROCESS: u32 = u32::MAX;
    const STD_INPUT_HANDLE: u32 = (-10i32) as u32;
    const STD_OUTPUT_HANDLE: u32 = (-11i32) as u32;
    const STD_ERROR_HANDLE: u32 = (-12i32) as u32;
    const FILE_TYPE_UNKNOWN: u32 = 0x0000;
    const HANDLE_FLAG_INHERIT: u32 = 0x0000_0001;
    const INVALID_HANDLE_VALUE: *mut c_void = std::ptr::without_provenance_mut(usize::MAX);

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(dw_process_id: u32) -> i32;
        fn GetStdHandle(n_std_handle: u32) -> *mut c_void;
        fn SetStdHandle(n_std_handle: u32, h_handle: *mut c_void) -> i32;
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
}

fn attach_console_for_cli() {
    #[cfg(windows)]
    win_console::attach_parent_console();
}

#[cfg(unix)]
#[expect(
    unsafe_code,
    reason = "Augment PATH on main thread before worker threads spawn so agent discovery and local stdio MCP work"
)]
pub(crate) fn apply_standard_unix_path_env() {
    if let Some(augmented) = zenpie_x::process::augment_unix_path_env_for_current_user() {
        unsafe { std::env::set_var("PATH", augmented) };
    }
}

#[cfg(not(unix))]
pub(crate) fn apply_standard_unix_path_env() {}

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
            cli::serve_ota::drain_daemon_for_apply(&apply);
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
            eprintln!("zenpie: {e}");
            return ExitCode::FAILURE;
        }
    }

    let raw_args: Vec<OsString> = std::env::args_os().collect();

    if let Some((home, command)) = parse_agent_fast_path(&raw_args) {
        attach_console_for_cli();
        return cli::agent::run_agent_command(home.as_ref(), command);
    }

    if let Some(code) = cli::legacy_bridge::try_run(&raw_args) {
        return code;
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
