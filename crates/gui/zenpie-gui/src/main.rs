#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(all(windows, target_env = "msvc"))]
extern crate vc_ltl as _;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use mimalloc::MiMalloc;
use zenpie_gui::GuiStartOptions;
use zenpie_gui_model::session::SessionStartOptions;

#[global_allocator]
static GLOBAL: MiMalloc = MiMalloc;

#[derive(Debug, Default)]
struct CliArgs {
    home: Option<PathBuf>,
    tray: bool,
    gateway_bin: Option<PathBuf>,
    url: Option<String>,
    key: Option<String>,
    pairing: Option<String>,
    no_local_gateway: bool,
    agent: Option<String>,
    trace: Option<String>,
    page: Option<String>,
    theme: Option<String>,
    lang: Option<String>,
    exit_after_ms: Option<u64>,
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
  --gui                    Open main window (default; kept for compatibility)\n\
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
  --lang <system|zh-CN|en-US>\n\
                           Override display language\n\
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
            "--gui" => {}
            "--gateway-bin" => {
                cli.gateway_bin = Some(PathBuf::from(take_val(&args, &mut idx, f, v)?));
            }
            "--url" => cli.url = Some(take_val(&args, &mut idx, f, v)?),
            "--key" => cli.key = Some(take_val(&args, &mut idx, f, v)?),
            "--pairing" => cli.pairing = Some(take_val(&args, &mut idx, f, v)?),
            "--no-local-gateway" => cli.no_local_gateway = true,
            "--agent" => cli.agent = Some(take_val(&args, &mut idx, f, v)?),
            "--trace" => cli.trace = Some(take_val(&args, &mut idx, f, v)?),
            "--page" => cli.page = Some(take_val(&args, &mut idx, f, v)?),
            "--theme" => cli.theme = Some(take_val(&args, &mut idx, f, v)?),
            "--lang" => {
                let raw = take_val(&args, &mut idx, f, v)?;
                let pref =
                    zenpie_gui_model::i18n::LocalePreference::parse(&raw).ok_or_else(|| {
                        format!("invalid --lang (expected system|zh-CN|en-US): {raw}")
                    })?;
                cli.lang = Some(pref.as_key().to_string());
            }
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
fn apply_standard_unix_path_env() {
    if let Some(augmented) = zenpie_x::process::augment_unix_path_env_for_current_user() {
        unsafe { std::env::set_var("PATH", augmented) };
    }
}

#[cfg(not(unix))]
fn apply_standard_unix_path_env() {}

#[expect(
    unsafe_code,
    reason = "Sync explicit --home to ZENPIE_HOME before spawning background threads"
)]
fn apply_explicit_home_env(home: &std::path::Path) {
    unsafe { std::env::set_var("ZENPIE_HOME", home) };
}

#[expect(
    unsafe_code,
    reason = "Sync explicit --lang to ZENPIE_LANG before spawning background threads or tray helper"
)]
fn apply_explicit_lang_env(lang: &str) {
    unsafe { std::env::set_var("ZENPIE_LANG", lang) };
}

fn run_gui_ota_apply(apply: &zenpie_x::ota::replace::ApplyArgs) -> ExitCode {
    zenpie_x::process::clear_std_handle_inheritance();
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
    zenpie_gui::configure_allocator();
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

    if let Some(ref home) = parsed.home {
        apply_explicit_home_env(home);
    }
    if let Some(ref lang) = parsed.lang {
        apply_explicit_lang_env(lang);
        zenpie_gui::locale::set_cli_lang_override(Some(lang));
    }
    apply_standard_unix_path_env();

    #[cfg(target_os = "macos")]
    if !parsed.tray && raw_args.len() <= 1 && zenpie_gui::launched_as_login_item() {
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
        zenpie_gui::run_tray_with_home(parsed.home);
        return ExitCode::SUCCESS;
    }

    if parsed.tray {
        #[cfg(target_os = "macos")]
        if !zenpie_gui::is_verify_or_screenshot_mode()
            && let Ok(exe) = std::env::current_exe()
        {
            let helper = zenpie_x::ota::resolve_tray_helper_exe(&exe);
            if helper != exe
                && zenpie_x::process::spawn_detached_and_reap(&helper, |cmd| {
                    cmd.arg("--tray");
                    if let Some(ref home) = parsed.home {
                        cmd.arg("--home").arg(home);
                    }
                    if let Some(ref lang) = parsed.lang {
                        cmd.arg("--lang").arg(lang);
                    }
                })
                .is_ok()
            {
                return ExitCode::SUCCESS;
            }
        }
        zenpie_gui::run_tray_with_home(parsed.home);
        return ExitCode::SUCCESS;
    }

    let opts = GuiStartOptions {
        home: parsed.home,
        page: parsed.page,
        agent: parsed.agent,
        trace: parsed.trace,
        theme: parsed.theme,
        lang: parsed.lang,
        exit_after_ms: parsed.exit_after_ms,
        session: SessionStartOptions {
            gateway_bin: parsed.gateway_bin,
            connect_url: parsed.url,
            connect_key: parsed.key,
            pairing_uri: parsed.pairing,
            no_local_gateway: parsed.no_local_gateway,
        },
    };
    zenpie_gui::run_with_options(opts);
    ExitCode::SUCCESS
}
