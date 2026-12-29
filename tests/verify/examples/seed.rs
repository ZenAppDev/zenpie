//! Prepare the scenario service without a window. `SEED=plugins` enables the plugins;
//! `SEED=all` also adds two vendors, their keys and their models; `SEED=ext` also copies the skill
//! in `~/word-check` into the library, for no agent.
#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use zenpie_api::{AdoptExternalSkillRequest, AdoptMode};
use zenpie_decl::{LoadMode, Targets};
use zenpie_gui_model::daemonctl::{DaemonCtl, DaemonOptions};
use zenpie_gui_model::hub::Request;
use zenpie_gui_model::local_gateway::{DAEMON_BIN_ENV_FALLBACK, GATEWAY_BIN_ENV};
use zenpie_gui_model::session::{Command, Update, connect_with_waker_and_ui_busy};

const CUSTOM: &str = "provider-custom";

fn vendor(id: &str, label: &str) -> Request {
    Request::SaveProviderStdInstance {
        plugin_id: CUSTOM.into(),
        id: id.into(),
        label: label.into(),
        protocol: id.into(),
        base_url: format!("http://127.0.0.1:4700/{id}"),
    }
}

#[tokio::main]
async fn main() {
    // The session starts its own binary as the service when none answers. This program is not a
    // service: without this line it starts itself for ever and fills the disk with its own log.
    if std::env::args().len() > 1 {
        std::process::exit(3);
    }
    let gateway_bin = std::env::var_os(GATEWAY_BIN_ENV)
        .or_else(|| std::env::var_os(DAEMON_BIN_ENV_FALLBACK))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::current_exe().expect("own path"));
    let ctl = DaemonCtl::start(&DaemonOptions::new(gateway_bin))
        .await
        .expect("attach");
    assert!(
        ctl.attached() && ctl.admin().base().ends_with(":4626"),
        "must use the scenario service"
    );
    let seed = std::env::var("SEED").unwrap_or_default();
    let vendors = seed != "plugins";

    let (commands, mut updates) =
        connect_with_waker_and_ui_busy(Default::default(), Arc::default());
    let (reply, replies) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        while let Ok((_, answer)) = replies.recv() {
            if let Err(e) = answer {
                println!("ERROR {e}");
            }
        }
    });
    let ask = |request: Request| {
        let _ = commands.send(Command::Hub {
            request: Box::new(request),
            reply: reply.clone(),
        });
    };

    let mut enabled = BTreeSet::new();
    let (mut added, mut keyed, mut copied) = (false, false, false);
    while let Ok(Some(update)) = tokio::time::timeout(Duration::from_secs(10), updates.recv()).await
    {
        match update {
            Update::LocalPlugins(s) => {
                let all = !s.installed.is_empty() && s.installed.iter().all(|p| p.active);
                if all && !vendors {
                    println!("ready");
                    return;
                }
                for p in s.installed {
                    if p.active && p.id == CUSTOM && vendors && !added {
                        added = true;
                        ask(vendor("anthropic", "Anthropic"));
                    }
                    if let Some(sha) = p.sha256.filter(|_| !p.active)
                        && enabled.insert(p.id.clone())
                    {
                        let _ = commands.send(Command::ConfirmPlugin {
                            id: p.id.clone(),
                            host: p.host,
                            expected_sha256: sha,
                        });
                        let _ = commands.send(Command::SetPluginEnabled {
                            id: p.id,
                            host: p.host,
                            enabled: true,
                        });
                    }
                }
            }
            Update::Notice(s) if s.contains("自定义接口「anthropic」") => {
                ask(vendor("openai", "OpenAI"));
            }
            Update::KeyPools(_) if added && !keyed => {
                keyed = true;
                for pool in ["anthropic", "openai"] {
                    ask(Request::AddPoolKey {
                        plugin: CUSTOM.into(),
                        pool: pool.into(),
                        req: zenpie_api::AddPoolKeyRequest {
                            label: "test".into(),
                            secret: "sk-test-not-a-real-key".into(),
                            weight: 1,
                            priority: 0,
                        },
                    });
                }
                let _ = commands.send(Command::RefreshProviderModels {
                    plugin_id: None,
                    provider_id: None,
                    sync_routes: true,
                });
            }
            Update::DetailedModels(m) if m.len() > 4 && seed == "ext" => {
                if !copied {
                    copied = true;
                    let home = std::env::var("HOME").expect("home");
                    let _ = commands.send(Command::AdoptExternalSkill(AdoptExternalSkillRequest {
                        source_path: format!("{home}/.agents/skills/word-check").into(),
                        skill_id: None,
                        desired_id: None,
                        origins_to_migrate: Vec::new(),
                        mode: AdoptMode::CopyOnly,
                        conflict_policy: Default::default(),
                        targets: Targets::Specific { agents: Vec::new() },
                        load_mode: LoadMode::Static,
                    }));
                }
            }
            Update::Snapshot(_, rows, _, _) if copied && !rows.is_empty() => {
                println!("ready");
                return;
            }
            Update::DetailedModels(m) if m.len() > 4 => {
                println!("ready");
                return;
            }
            Update::Notice(s) => println!("{s}"),
            Update::Error(s) => println!("ERROR {s}"),
            _ => {}
        }
    }
    println!("timed out");
}
