#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(all(windows, target_env = "msvc"))]
extern crate vc_ltl as _;

mod app;
mod model;
#[cfg(any(target_os = "windows", target_os = "macos"))]
mod tray_popover;
#[cfg(any(target_os = "windows", target_os = "macos"))]
mod tray_popup;
mod ui;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use crate::model::session::SessionStartOptions;
use mimalloc::MiMalloc;

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

pub(crate) mod process_memory {
    use mimalloc::sys::{
        mi_option_arena_purge_mult, mi_option_purge_decommits, mi_option_purge_delay,
    };

    pub(crate) fn configure_allocator() {
        mimalloc::option_set(mi_option_purge_decommits, 1);
        mimalloc::option_set(mi_option_purge_delay, 50);
        mimalloc::option_set(mi_option_arena_purge_mult, 2);
    }

    pub(crate) fn collect_allocator_force(force: bool) {
        mimalloc::collect(force);
    }
}

#[derive(Debug, Default)]
pub(crate) struct CliArgs {
    pub(crate) home: Option<PathBuf>,
    pub(crate) tray: bool,
    pub(crate) demo: bool,
    pub(crate) gateway_bin: Option<PathBuf>,
    pub(crate) url: Option<String>,
    pub(crate) key: Option<String>,
    pub(crate) pairing: Option<String>,
    pub(crate) no_local_gateway: bool,
    pub(crate) agent: Option<String>,
    pub(crate) trace: Option<String>,
    pub(crate) page: Option<String>,
    pub(crate) theme: Option<String>,
    pub(crate) drawer: bool,
    pub(crate) size: Option<String>,
    pub(crate) exit_after_ms: Option<u64>,
}

impl CliArgs {
    pub(crate) fn session_options(&self) -> SessionStartOptions {
        SessionStartOptions {
            gateway_bin: self.gateway_bin.clone(),
            connect_url: self.url.clone(),
            connect_key: self.key.clone(),
            pairing_uri: self.pairing.clone(),
            no_local_gateway: self.no_local_gateway,
        }
    }
}

enum ParseOutcome {
    Parsed(Box<CliArgs>),
    Help,
    Version,
}

const HELP_TEXT: &str = "ZenPie Desktop GUI\n\
Usage: zenpie-gui [OPTIONS]\n\
Options:\n\
  --tray                   Launch resident system tray process\n\
  --demo                   Launch UI with offline preview fixture data\n\
  --home <PATH>            Data home directory (env: ZENPIE_HOME)\n\
  --gateway-bin <PATH>     Explicit path to local zenpie gateway binary\n\
  --url <URL>              Connect directly to gateway admin URL\n\
  --key <KEY>              Admin key for direct gateway connection\n\
  --pairing <URI>          Connect via zenpie:// pairing URI\n\
  --no-local-gateway       Skip local gateway discovery and auto-start\n\
  --page <KEY>             Open specific page on startup\n\
  --agent <ID>             Focus specific agent on startup\n\
  --trace <ID>             Focus specific request trace on startup\n\
  --theme <light|dark>     Override initial theme\n\
  --drawer                 Open initial detail drawer\n\
  --size <WxH>             Explicit window size (e.g. 1400x880)\n\
  --exit-after-ms <MS>     Exit automatically after delay\n\
  -h, --help               Print help\n\
  -V, --version            Print version\n";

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

fn split_flag(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((k, v)) if k.starts_with("--") => (k, Some(v)),
        _ => (arg, None),
    }
}

fn parse_cli(raw: &[OsString]) -> Result<ParseOutcome, String> {
    let args: Vec<String> = raw
        .iter()
        .skip(1)
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    let mut idx = 0usize;
    let mut cli = CliArgs {
        home: std::env::var_os("ZENPIE_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from),
        ..CliArgs::default()
    };

    let take_val = |args: &[String],
                    idx: &mut usize,
                    flag: &str,
                    inline: Option<&str>|
     -> Result<String, String> {
        if let Some(v) = inline {
            return Ok(v.to_string());
        }
        let next = args
            .get(*idx)
            .cloned()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        *idx += 1;
        Ok(next)
    };

    while let Some(arg) = args.get(idx).cloned() {
        idx += 1;
        let (f, v) = split_flag(&arg);
        match f {
            "-h" | "--help" => return Ok(ParseOutcome::Help),
            "-V" | "--version" => return Ok(ParseOutcome::Version),
            "--home" => cli.home = Some(PathBuf::from(take_val(&args, &mut idx, f, v)?)),
            "--tray" => cli.tray = true,
            "--demo" => cli.demo = true,
            "--gateway-bin" => {
                cli.gateway_bin = Some(PathBuf::from(take_val(&args, &mut idx, f, v)?));
            }
            "--url" => cli.url = Some(take_val(&args, &mut idx, f, v)?),
            "--key" => cli.key = Some(take_val(&args, &mut idx, f, v)?),
            "--pairing" => cli.pairing = Some(take_val(&args, &mut idx, f, v)?),
            "--no-local-gateway" => cli.no_local_gateway = true,
            "--drawer" => cli.drawer = true,
            "--agent" => cli.agent = Some(take_val(&args, &mut idx, f, v)?),
            "--trace" => cli.trace = Some(take_val(&args, &mut idx, f, v)?),
            "--page" => cli.page = Some(take_val(&args, &mut idx, f, v)?),
            "--theme" => cli.theme = Some(take_val(&args, &mut idx, f, v)?),
            "--size" => cli.size = Some(take_val(&args, &mut idx, f, v)?),
            "--exit-after-ms" => {
                cli.exit_after_ms = Some(
                    take_val(&args, &mut idx, f, v)?
                        .parse::<u64>()
                        .map_err(|e| format!("invalid --exit-after-ms: {e}"))?,
                );
            }
            other => return Err(format!("unknown option: {other}")),
        }
    }

    Ok(ParseOutcome::Parsed(Box::new(cli)))
}

#[cfg(unix)]
#[expect(
    unsafe_code,
    reason = "Augment PATH on desktop launchers before spawning worker threads"
)]
pub(crate) fn apply_standard_unix_path_env() {
    if let Some(augmented) = zenpie_x::process::augment_unix_path_env_for_current_user() {
        unsafe { std::env::set_var("PATH", augmented) };
    }
}

#[cfg(not(unix))]
pub(crate) fn apply_standard_unix_path_env() {}

fn run_gui_ota_apply(apply: &zenpie_x::ota::replace::ApplyArgs) -> ExitCode {
    let mut sink = Vec::new();
    let _ = std::io::Read::read_to_end(&mut std::io::stdin(), &mut sink);
    if let Some(runtime_dir) = apply
        .runtime_dir
        .clone()
        .or_else(|| apply.effective_runtime_dir())
    {
        zenpie_x::daemon::quiesce_ipc_peer_blocking(
            &runtime_dir,
            "zenpie-gui",
            Duration::from_secs(5),
        );
        zenpie_x::daemon::quiesce_ipc_peer_blocking(
            &runtime_dir,
            "zenpie-tray",
            Duration::from_secs(5),
        );
    }
    match zenpie_x::ota::replace::run_apply_helper(apply, false) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("zenpie-gui: {e}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    process_memory::configure_allocator();
    match zenpie_x::ota::replace::parse_apply_args_os(std::env::args_os()) {
        Ok(Some(apply)) => return run_gui_ota_apply(&apply),
        Ok(None) => {}
        Err(e) => {
            eprintln!("zenpie-gui: {e}");
            return ExitCode::FAILURE;
        }
    }

    let raw_args = filter_platform_args(std::env::args_os());
    let parsed = match parse_cli(&raw_args) {
        Ok(ParseOutcome::Parsed(c)) => *c,
        Ok(ParseOutcome::Help) => {
            print!("{HELP_TEXT}");
            return ExitCode::SUCCESS;
        }
        Ok(ParseOutcome::Version) => {
            println!("zenpie-gui {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            eprintln!("zenpie-gui: {err}");
            return ExitCode::from(2);
        }
    };

    #[cfg(target_os = "macos")]
    if !parsed.tray && raw_args.len() <= 1 && app::launched_as_login_item() {
        if let Ok(exe) = std::env::current_exe() {
            let helper = zenpie_x::ota::resolve_tray_helper_exe(&exe);
            if helper != exe
                && zenpie_x::process::spawn_detached_and_reap(&helper, |cmd| {
                    cmd.arg("--tray");
                })
                .is_ok()
            {
                return ExitCode::SUCCESS;
            }
        }
        return app::run_tray(parsed.home);
    }

    if parsed.tray {
        #[cfg(target_os = "macos")]
        if let Ok(exe) = std::env::current_exe() {
            let helper = zenpie_x::ota::resolve_tray_helper_exe(&exe);
            if helper != exe
                && zenpie_x::process::spawn_detached_and_reap(&helper, |cmd| {
                    cmd.arg("--tray");
                    if let Some(ref home) = parsed.home {
                        cmd.arg("--home").arg(home);
                    }
                })
                .is_ok()
            {
                return ExitCode::SUCCESS;
            }
        }
        return app::run_tray(parsed.home);
    }

    let gui_args = match app::GuiArgs::from_cli(&parsed) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("zenpie-gui: {e}");
            return ExitCode::FAILURE;
        }
    };
    app::run_gui(parsed.home, gui_args)
}
