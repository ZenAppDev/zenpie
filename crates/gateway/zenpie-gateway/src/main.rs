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
    reason = "Windows OTA update helper requires clearing std handle inheritance via kernel32"
)]
pub(crate) mod win_console {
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

    pub(crate) fn clear_std_handle_inheritance() {
        for kind in [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            let handle = unsafe { GetStdHandle(kind) };
            if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
                unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) };
            }
        }
    }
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
        return cli::agent::run_agent_command(home.as_ref(), command);
    }

    let parsed = match parse_cli(&raw_args) {
        Ok(ParseOutcome::Parsed(c)) => *c,
        Ok(ParseOutcome::Help(text)) => {
            print!("{text}");
            return ExitCode::SUCCESS;
        }
        Ok(ParseOutcome::Version) => {
            println!("zenpie {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            eprintln!("zenpie: {err}");
            return ExitCode::from(2);
        }
    };

    match parsed.command {
        Some(cli::Command::Agent { command }) => {
            cli::agent::run_agent_command(parsed.home.as_ref(), command)
        }
        Some(cmd) => cli::run_command(parsed.home.as_ref(), cmd),
        None => {
            print!(
                "zenpie {}\nUse --help for usage.\n",
                env!("CARGO_PKG_VERSION")
            );
            ExitCode::SUCCESS
        }
    }
}
