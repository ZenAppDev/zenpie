use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::PathBuf;

use super::agent::AgentCommand;
use super::keys::KeyCommand;
use super::{
    AdminHeaderCommand, CliUpdateChannel, Command, PeersCommand, PluginsCommand, SafeModeCommand,
    SourcesCommand, SyncCommand, UpdateCommand,
};

#[derive(Debug, Default)]
pub(crate) struct CliArgs {
    pub(crate) home: Option<PathBuf>,
    pub(crate) gui: bool,
    pub(crate) tray: bool,
    pub(crate) demo: bool,
    pub(crate) agent: Option<String>,
    pub(crate) trace: Option<String>,
    pub(crate) page: Option<String>,
    pub(crate) theme: Option<String>,
    pub(crate) drawer: bool,
    pub(crate) size: Option<String>,
    pub(crate) exit_after_ms: Option<u64>,
    pub(crate) command: Option<Command>,
}

#[derive(Debug)]
pub(crate) enum ParseOutcome {
    Parsed(Box<CliArgs>),
    Help(String),
    Version,
}

const HELP_TEXT: &str = "ZenPie: unified AI model and tool manager\n\
Usage: zenpie [OPTIONS] [COMMAND]\n\
Options:\n\
  --home <PATH>         Data home directory (env: ZENPIE_HOME)\n\
  --gui                 Launch desktop main window\n\
  --tray                Launch resident tray process\n\
  -h, --help            Print help\n\
  -V, --version         Print version\n\
Commands: version, serve, stop, status, mcp, key, plugins, peers, sync, update, safe-mode, agent\n";

struct Cursor {
    args: Vec<String>,
    idx: usize,
}

impl Cursor {
    fn from_os(raw: &[OsString]) -> Self {
        Self {
            args: raw
                .iter()
                .skip(1)
                .map(|s| s.to_string_lossy().into_owned())
                .collect(),
            idx: 0,
        }
    }
    fn next(&mut self) -> Option<String> {
        let item = self.args.get(self.idx).cloned();
        if item.is_some() {
            self.idx += 1;
        }
        item
    }
    fn rest(&self) -> &[String] {
        &self.args[self.idx..]
    }
    fn has_flag(&self, flag: &str) -> bool {
        self.rest().iter().any(|x| x == flag)
    }
    fn take(&mut self, flag: &str, inline: Option<&str>) -> Result<String, String> {
        match inline {
            Some(v) => Ok(v.to_string()),
            None => self
                .next()
                .ok_or_else(|| format!("missing value for {flag}")),
        }
    }
}

fn split_flag(arg: &str) -> (&str, Option<&str>) {
    match arg.split_once('=') {
        Some((k, v)) if k.starts_with("--") => (k, Some(v)),
        _ => (arg, None),
    }
}

fn env_opt(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn req(cur: &mut Cursor, name: &str) -> Result<String, String> {
    cur.next()
        .ok_or_else(|| format!("missing required argument <{name}>"))
}

fn parse_channel(raw: &str) -> Result<CliUpdateChannel, String> {
    match raw {
        "stable" => Ok(CliUpdateChannel::Stable),
        "prerelease" => Ok(CliUpdateChannel::Prerelease),
        _ => Err(format!("invalid update channel: {raw}")),
    }
}

fn parse_addr(flag: &str, val: &str) -> Result<SocketAddr, String> {
    val.parse().map_err(|e| format!("invalid {flag}: {e}"))
}

fn conflict(cond: bool, msg: &str) -> Result<(), String> {
    if cond { Err(msg.into()) } else { Ok(()) }
}

macro_rules! scan_flags {
    ($cur:expr, $f:ident, $v:ident; $($arm:tt)*) => {{
        while let Some(a) = $cur.next() {
            let ($f, $v) = split_flag(&a);
            match $f {
                $($arm)*
                other => return Err(format!("unknown option: {other}")),
            }
        }
    }};
}

pub(crate) fn parse_cli(raw: &[OsString]) -> Result<ParseOutcome, String> {
    let mut cur = Cursor::from_os(raw);
    let mut cli = CliArgs {
        home: env_opt("ZENPIE_HOME").map(PathBuf::from),
        ..CliArgs::default()
    };
    while let Some(arg) = cur.next() {
        let (f, v) = split_flag(&arg);
        match f {
            "-h" | "--help" => return Ok(ParseOutcome::Help(HELP_TEXT.to_string())),
            "-V" | "--version" => return Ok(ParseOutcome::Version),
            "--home" => cli.home = Some(PathBuf::from(cur.take(f, v)?)),
            "--gui" => cli.gui = true,
            "--tray" => cli.tray = true,
            "--demo" => cli.demo = true,
            "--drawer" => cli.drawer = true,
            "--agent" => cli.agent = Some(cur.take(f, v)?),
            "--trace" => cli.trace = Some(cur.take(f, v)?),
            "--page" => cli.page = Some(cur.take(f, v)?),
            "--theme" => cli.theme = Some(cur.take(f, v)?),
            "--size" => cli.size = Some(cur.take(f, v)?),
            "--exit-after-ms" => {
                cli.exit_after_ms = Some(
                    cur.take(f, v)?
                        .parse::<u64>()
                        .map_err(|e| format!("invalid --exit-after-ms: {e}"))?,
                );
            }
            cmd if !cmd.starts_with('-') => {
                if let Some(help) = parse_command(cmd, &mut cur, &mut cli, raw)? {
                    return Ok(ParseOutcome::Help(help));
                }
                break;
            }
            other => return Err(format!("unknown option: {other}")),
        }
    }
    conflict(
        cli.gui && cli.tray,
        "`--gui` and `--tray` cannot be used together",
    )?;
    let gui_only = cli.demo
        || cli.drawer
        || cli.agent.is_some()
        || cli.trace.is_some()
        || cli.page.is_some()
        || cli.theme.is_some()
        || cli.size.is_some()
        || cli.exit_after_ms.is_some();
    conflict(gui_only && !cli.gui, "GUI flags require `--gui`")?;
    Ok(ParseOutcome::Parsed(Box::new(cli)))
}

fn parse_command(
    cmd: &str,
    cur: &mut Cursor,
    cli: &mut CliArgs,
    raw_os: &[OsString],
) -> Result<Option<String>, String> {
    let command = match cmd {
        "version" => {
            let mut json = false;
            scan_flags!(cur, f, _v;
                "--json" => json = true,
                "-h" | "--help" => return Ok(Some("Usage: zenpie version [--json]\n".into())),
            );
            Command::Version { json }
        }
        "serve" => {
            let mut inference_addr: SocketAddr = "127.0.0.1:3625".parse().expect("addr");
            let mut admin_addr: SocketAddr = "127.0.0.1:3626".parse().expect("addr");
            let (mut headless, mut dev_allow_private_network) = (false, false);
            let (mut zone, mut env) = (env_opt("ZENPIE_ZONE"), env_opt("ZENPIE_ENV"));
            let mut allow_stdio_mcp = env_opt("ZENPIE_ALLOW_STDIO_MCP")
                .is_some_and(|v| matches!(v.to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
            scan_flags!(cur, f, v;
                "--home" => cli.home = Some(PathBuf::from(cur.take(f, v)?)),
                "--inference-addr" => inference_addr = parse_addr(f, &cur.take(f, v)?)?,
                "--admin-addr" => admin_addr = parse_addr(f, &cur.take(f, v)?)?,
                "--headless" => headless = true,
                "--zone" => zone = Some(cur.take(f, v)?),
                "--env" => env = Some(cur.take(f, v)?),
                "--dev-allow-private-network" => dev_allow_private_network = true,
                "--allow-stdio-mcp" => allow_stdio_mcp = true,
                "-h" | "--help" => return Ok(Some("Usage: zenpie serve [--inference-addr ADDR] [--admin-addr ADDR] [--headless] [--zone Z] [--env E] [--allow-stdio-mcp]\n".into())),
            );
            Command::Serve {
                inference_addr,
                admin_addr,
                headless,
                zone,
                env,
                dev_allow_private_network,
                allow_stdio_mcp,
            }
        }
        "stop" => Command::Stop,
        "status" => Command::Status,
        "mcp" => {
            let (mut profile, mut api_key) = (None, env_opt("ZENPIE_API_KEY"));
            scan_flags!(cur, f, v;
                "--home" => cli.home = Some(PathBuf::from(cur.take(f, v)?)),
                "--profile" => profile = Some(cur.take(f, v)?),
                "--api-key" => api_key = Some(cur.take(f, v)?),
                "-h" | "--help" => return Ok(Some("Usage: zenpie mcp [--profile NAME] [--api-key KEY]\n".into())),
            );
            Command::Mcp { profile, api_key }
        }
        "key" => Command::Key {
            command: parse_key_command(cur, cli)?,
        },
        "admin-header" => Command::AdminHeader {
            command: parse_admin_header(cur)?,
        },
        "plugins" => Command::Plugins {
            command: parse_plugins(cur, cli)?,
        },
        "peers" => Command::Peers {
            command: parse_peers(cur)?,
        },
        "sync" => Command::Sync {
            command: parse_sync(cur)?,
        },
        "update" => Command::Update {
            command: parse_update(cur)?,
        },
        "safe-mode" => {
            let mut state_dir = env_opt("ZENPIE_STATE_DIR").map(PathBuf::from);
            let mut sub_cmd = None;
            while let Some(a) = cur.next() {
                let (f, v) = split_flag(&a);
                match f {
                    "--state-dir" => state_dir = Some(PathBuf::from(cur.take(f, v)?)),
                    "status" => {
                        sub_cmd = Some(SafeModeCommand::Status {
                            json: cur.has_flag("--json"),
                        });
                        break;
                    }
                    "clear" => {
                        sub_cmd = Some(SafeModeCommand::Clear);
                        break;
                    }
                    "release" => {
                        sub_cmd = Some(SafeModeCommand::Release {
                            plugin_id: req(cur, "PLUGIN_ID")?,
                        });
                        break;
                    }
                    other => return Err(format!("unknown safe-mode arg: {other}")),
                }
            }
            Command::SafeMode {
                state_dir: state_dir.ok_or_else(|| "missing --state-dir".to_string())?,
                command: sub_cmd.ok_or_else(|| "missing safe-mode subcommand".to_string())?,
            }
        }
        "agent" => Command::Agent {
            command: match req(cur, "SUBCOMMAND")?.as_str() {
                "run" => AgentCommand::Run {
                    id: req(cur, "ID")?,
                    args: raw_os.get(cur.idx + 1..).unwrap_or(&[]).to_vec(),
                },
                "env" => AgentCommand::Env {
                    id: req(cur, "ID")?,
                },
                other => return Err(format!("unknown agent subcommand: {other}")),
            },
        },
        other => return Err(format!("unknown command: {other}")),
    };
    cli.command = Some(command);
    Ok(None)
}

fn parse_key_command(cur: &mut Cursor, cli: &mut CliArgs) -> Result<KeyCommand, String> {
    match req(cur, "SUBCOMMAND")?.as_str() {
        "list" => {
            let mut json = false;
            scan_flags!(cur, f, v;
                "--home" => cli.home = Some(PathBuf::from(cur.take(f, v)?)),
                "--json" => json = true,
            );
            Ok(KeyCommand::List { json })
        }
        "add" => {
            let (mut admin, mut api, mut json) = (false, false, false);
            let mut label = "cli".to_string();
            scan_flags!(cur, f, v;
                "--home" => cli.home = Some(PathBuf::from(cur.take(f, v)?)),
                "--admin" => admin = true,
                "--api" => api = true,
                "--label" => label = cur.take(f, v)?,
                "--json" => json = true,
            );
            conflict(admin && api, "--admin and --api conflict")?;
            Ok(KeyCommand::Add {
                admin,
                api,
                label,
                json,
            })
        }
        "pair" => {
            let (mut url, mut json) = (None, false);
            let mut label = "remote-desktop".to_string();
            scan_flags!(cur, f, v;
                "--home" => cli.home = Some(PathBuf::from(cur.take(f, v)?)),
                "--url" => url = Some(cur.take(f, v)?),
                "--label" => label = cur.take(f, v)?,
                "--json" => json = true,
            );
            Ok(KeyCommand::Pair { url, label, json })
        }
        "remove" => Ok(KeyCommand::Remove {
            id: req(cur, "ID")?,
        }),
        "rotate" => Ok(KeyCommand::Rotate {
            id: req(cur, "ID")?,
            json: cur.has_flag("--json"),
        }),
        other => Err(format!("unknown key subcommand: {other}")),
    }
}

fn parse_admin_header(cur: &mut Cursor) -> Result<AdminHeaderCommand, String> {
    match req(cur, "SUBCOMMAND")?.as_str() {
        "list" => Ok(AdminHeaderCommand::List),
        "add" => {
            let mut label = "cli".to_string();
            while let Some(a) = cur.next() {
                let (f, v) = split_flag(&a);
                if f == "--label" {
                    label = cur.take(f, v)?;
                }
            }
            Ok(AdminHeaderCommand::Add { label })
        }
        "remove" => Ok(AdminHeaderCommand::Remove {
            id: req(cur, "ID")?,
        }),
        "rotate" => Ok(AdminHeaderCommand::Rotate {
            id: req(cur, "ID")?,
        }),
        other => Err(format!("unknown admin-header subcommand: {other}")),
    }
}

fn opt_flag(cur: &mut Cursor, target: &str) -> Result<Option<String>, String> {
    let mut out = None;
    while let Some(a) = cur.next() {
        let (f, v) = split_flag(&a);
        if f == target {
            out = Some(cur.take(f, v)?);
        }
    }
    Ok(out)
}

fn parse_plugins(cur: &mut Cursor, cli: &mut CliArgs) -> Result<PluginsCommand, String> {
    match req(cur, "SUBCOMMAND")?.as_str() {
        "list" => {
            let mut plugins_dir = env_opt("ZENPIE_PLUGINS_DIR").map(PathBuf::from);
            let (mut ledger, mut active, mut headless, mut json) = (None, None, false, false);
            scan_flags!(cur, f, v;
                "--home" => cli.home = Some(PathBuf::from(cur.take(f, v)?)),
                "--plugins-dir" => plugins_dir = Some(PathBuf::from(cur.take(f, v)?)),
                "--ledger" => ledger = Some(PathBuf::from(cur.take(f, v)?)),
                "--active" => active = Some(cur.take(f, v)?.split(',').map(str::to_string).collect()),
                "--headless" => headless = true,
                "--json" => json = true,
            );
            Ok(PluginsCommand::List {
                plugins_dir,
                ledger,
                active,
                headless,
                json,
            })
        }
        "confirm" => Ok(PluginsCommand::Confirm {
            id: req(cur, "ID")?,
            sha256: opt_flag(cur, "--sha256")?.ok_or_else(|| "missing --sha256".to_string())?,
        }),
        "enable" => Ok(PluginsCommand::Enable {
            id: req(cur, "ID")?,
        }),
        "disable" => Ok(PluginsCommand::Disable {
            id: req(cur, "ID")?,
        }),
        "reload" => Ok(PluginsCommand::Reload {
            id: req(cur, "ID")?,
        }),
        "remove" => Ok(PluginsCommand::Remove {
            id: req(cur, "ID")?,
        }),
        "rollback" => Ok(PluginsCommand::Rollback {
            id: req(cur, "ID")?,
        }),
        "pin" => Ok(PluginsCommand::Pin {
            id: req(cur, "ID")?,
        }),
        "unpin" => Ok(PluginsCommand::Unpin {
            id: req(cur, "ID")?,
        }),
        "switch" => Ok(PluginsCommand::Switch {
            id: req(cur, "ID")?,
        }),
        "check-updates" => Ok(PluginsCommand::CheckUpdates),
        "sources" => Ok(PluginsCommand::Sources {
            command: match req(cur, "SUBCOMMAND")?.as_str() {
                "list" => SourcesCommand::List,
                "add" => SourcesCommand::Add {
                    id: req(cur, "ID")?,
                    repository: req(cur, "REPOSITORY")?,
                    index_url: opt_flag(cur, "--index-url")?,
                },
                "remove" => SourcesCommand::Remove {
                    id: req(cur, "ID")?,
                },
                other => return Err(format!("unknown sources subcommand: {other}")),
            },
        }),
        "discover" => {
            let (mut source, mut new) = (None, false);
            scan_flags!(cur, f, v;
                "--source" => source = Some(cur.take(f, v)?),
                "--new" => new = true,
            );
            Ok(PluginsCommand::Discover { source, new })
        }
        "install" => {
            let (mut id, mut source, mut yes_permissions, mut sha256) = (None, None, false, None);
            scan_flags!(cur, f, v;
                "--source" => source = Some(cur.take(f, v)?),
                "--yes-permissions" => yes_permissions = true,
                "--sha256" => sha256 = Some(cur.take(f, v)?),
                pos if !pos.starts_with('-') => id = Some(pos.to_string()),
            );
            let id = id.ok_or_else(|| "missing required argument <ID>".to_string())?;
            Ok(PluginsCommand::Install {
                id,
                source,
                yes_permissions,
                sha256,
            })
        }
        "update" => {
            let (mut id, mut yes_unchanged_perms, mut yes_permissions, mut sha256) =
                (None, false, false, None);
            scan_flags!(cur, f, v;
                "--yes-unchanged-perms" => yes_unchanged_perms = true,
                "--yes-permissions" => yes_permissions = true,
                "--sha256" => sha256 = Some(cur.take(f, v)?),
                pos if !pos.starts_with('-') => id = Some(pos.to_string()),
            );
            conflict(
                yes_unchanged_perms && sha256.is_some(),
                "--yes-unchanged-perms and --sha256 conflict",
            )?;
            Ok(PluginsCommand::Update {
                id,
                yes_unchanged_perms,
                yes_permissions,
                sha256,
            })
        }
        "pack" => {
            let dir = PathBuf::from(req(cur, "DIR")?);
            let mut output = None;
            scan_flags!(cur, f, v;
                "-o" | "--output" => output = Some(PathBuf::from(cur.take(f, v)?)),
            );
            Ok(PluginsCommand::Pack { dir, output })
        }
        other => Err(format!("unknown plugins subcommand: {other}")),
    }
}

fn parse_peers(cur: &mut Cursor) -> Result<PeersCommand, String> {
    match req(cur, "SUBCOMMAND")?.as_str() {
        "list" => Ok(PeersCommand::List),
        "remove" => Ok(PeersCommand::Remove {
            id: req(cur, "ID")?,
        }),
        "probe" => Ok(PeersCommand::Probe {
            id: req(cur, "ID")?,
        }),
        "add" => {
            let (id, inference_url) = (req(cur, "ID")?, req(cur, "INFERENCE_URL")?);
            let (mut api_key, mut name, mut zone, mut env, mut admin_url, mut proxy) =
                (None, None, None, None, None, None);
            let mut allow_insecure_http = false;
            scan_flags!(cur, f, v;
                "--api-key" => api_key = Some(cur.take(f, v)?),
                "--name" => name = Some(cur.take(f, v)?),
                "--zone" => zone = Some(cur.take(f, v)?),
                "--env" => env = Some(cur.take(f, v)?),
                "--admin-url" => admin_url = Some(cur.take(f, v)?),
                "--proxy" => proxy = Some(cur.take(f, v)?),
                "--allow-insecure-http" => allow_insecure_http = true,
            );
            Ok(PeersCommand::Add {
                id,
                inference_url,
                api_key: api_key.ok_or_else(|| "missing --api-key".to_string())?,
                name,
                zone,
                env,
                admin_url,
                proxy,
                allow_insecure_http,
            })
        }
        other => Err(format!("unknown peers subcommand: {other}")),
    }
}

fn parse_sync(cur: &mut Cursor) -> Result<SyncCommand, String> {
    match req(cur, "SUBCOMMAND")?.as_str() {
        "init" => {
            let (mut remote_url, mut url, mut owner, mut repo) = (None, None, None, None);
            let mut branch = "main".to_string();
            let mut token = env_opt("ZENPIE_SYNC_GIT_TOKEN");
            let (mut enable_secrets, mut sync_key, mut device_name) = (false, None, None);
            scan_flags!(cur, f, v;
                "--url" => url = Some(cur.take(f, v)?),
                "--owner" => owner = Some(cur.take(f, v)?),
                "--repo" => repo = Some(cur.take(f, v)?),
                "--branch" => branch = cur.take(f, v)?,
                "--token" => token = Some(cur.take(f, v)?),
                "--enable-secrets" => enable_secrets = true,
                "--sync-key" => sync_key = Some(cur.take(f, v)?),
                "--device-name" => device_name = Some(cur.take(f, v)?),
                pos if !pos.starts_with('-') => remote_url = Some(pos.to_string()),
            );
            Ok(SyncCommand::Init {
                remote_url,
                url,
                owner,
                repo,
                branch,
                token,
                enable_secrets,
                sync_key,
                device_name,
            })
        }
        "test" => Ok(SyncCommand::Test),
        "status" => Ok(SyncCommand::Status),
        "fetch" => Ok(SyncCommand::Fetch),
        "pull" => Ok(SyncCommand::Pull {
            apply: cur.has_flag("--apply"),
        }),
        "push" => {
            let mut message = None;
            while let Some(a) = cur.next() {
                let (f, v) = split_flag(&a);
                if matches!(f, "-m" | "--message") {
                    message = Some(cur.take(f, v)?);
                }
            }
            Ok(SyncCommand::Push { message })
        }
        "resolve" => {
            let path = req(cur, "PATH")?;
            let (keep_local, accept_remote) = (
                cur.has_flag("--keep-local"),
                cur.has_flag("--accept-remote"),
            );
            conflict(
                keep_local && accept_remote,
                "--keep-local and --accept-remote conflict",
            )?;
            Ok(SyncCommand::Resolve {
                path,
                keep_local,
                accept_remote,
            })
        }
        other => Err(format!("unknown sync subcommand: {other}")),
    }
}

fn parse_update(cur: &mut Cursor) -> Result<UpdateCommand, String> {
    match req(cur, "SUBCOMMAND")?.as_str() {
        sub @ ("check" | "apply") => {
            let (mut json, mut yes, mut no_relaunch, mut prerelease) = (false, false, false, false);
            let (mut channel, mut api_base, mut download_base) = (None, None, None);
            scan_flags!(cur, f, v;
                "--json" if sub == "check" => json = true,
                "--yes" if sub == "apply" => yes = true,
                "--no-relaunch" if sub == "apply" => no_relaunch = true,
                "--channel" => channel = Some(parse_channel(&cur.take(f, v)?)?),
                "--prerelease" => prerelease = true,
                "--api-base" => api_base = Some(cur.take(f, v)?),
                "--download-base" => download_base = Some(cur.take(f, v)?),
            );
            Ok(if sub == "check" {
                UpdateCommand::Check {
                    json,
                    channel,
                    prerelease,
                    api_base,
                    download_base,
                }
            } else {
                UpdateCommand::Apply {
                    yes,
                    no_relaunch,
                    channel,
                    prerelease,
                    api_base,
                    download_base,
                }
            })
        }
        "auto" => {
            let (on, off, json) = (
                cur.has_flag("--on"),
                cur.has_flag("--off"),
                cur.has_flag("--json"),
            );
            conflict(on && off, "--on and --off conflict")?;
            Ok(UpdateCommand::Auto { on, off, json })
        }
        other => Err(format!("unknown update subcommand: {other}")),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{ParseOutcome, parse_cli};
    use crate::cli::{Command, PluginsCommand};

    fn os(args: &[&str]) -> Vec<OsString> {
        args.iter().map(OsString::from).collect()
    }

    #[test]
    fn parse_plugins_install_and_update_confirmation_flags() {
        let install = parse_cli(&os(&[
            "zenpie",
            "plugins",
            "install",
            "demo-plugin",
            "--yes-permissions",
            "--sha256",
            "deadbeef",
        ]))
        .expect("parse install flags");
        let ParseOutcome::Parsed(cli) = install else {
            panic!("expected Parsed");
        };
        assert!(matches!(
            cli.command,
            Some(Command::Plugins {
                command: PluginsCommand::Install {
                    ref id,
                    source: None,
                    yes_permissions: true,
                    sha256: Some(ref sha),
                }
            }) if id == "demo-plugin" && sha == "deadbeef"
        ));

        let update = parse_cli(&os(&[
            "zenpie",
            "plugins",
            "update",
            "demo-plugin",
            "--yes-permissions",
            "--sha256=deadbeef",
        ]))
        .expect("parse update flags");
        let ParseOutcome::Parsed(cli) = update else {
            panic!("expected Parsed");
        };
        assert!(matches!(
            cli.command,
            Some(Command::Plugins {
                command: PluginsCommand::Update {
                    id: Some(ref id),
                    yes_unchanged_perms: false,
                    yes_permissions: true,
                    sha256: Some(ref sha),
                }
            }) if id == "demo-plugin" && sha == "deadbeef"
        ));

        let err = parse_cli(&os(&[
            "zenpie",
            "plugins",
            "update",
            "--yes-unchanged-perms",
            "--sha256",
            "deadbeef",
        ]))
        .expect_err("conflicting update flags must fail");
        assert!(err.contains("conflict"), "got {err}");
    }
}
