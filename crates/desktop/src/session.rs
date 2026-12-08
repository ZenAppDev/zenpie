//! 窗口与本机双宿主之间的异步通信。所有网络和插件调用都在后台运行。
use crate::daemonctl::{DaemonCtl, DaemonOptions};
use crate::matrix::{Matrix, MatrixRow};
use crate::shell::CapabilityPlugin;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zenpie_agent::LocalHost;
use zenpie_client::AdminClient;
use zenpie_decl::PageLayout;

#[derive(Debug)]
pub(crate) enum Update {
    Snapshot(Vec<CapabilityPlugin>, Vec<MatrixRow>, Vec<String>),
    Saved(MatrixRow),
    Error(String),
}

pub(crate) fn connect() -> (UnboundedSender<MatrixRow>, UnboundedReceiver<Update>) {
    let (commands, requests) = unbounded_channel();
    let (events, updates) = unbounded_channel();
    std::thread::spawn(move || {
        let result = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
            .and_then(|rt| rt.block_on(run(requests, &events)));
        if let Err(message) = result {
            let _ = events.send(Update::Error(message));
        }
    });
    (commands, updates)
}

async fn snapshot(
    admin: &AdminClient,
    host: &LocalHost,
    matrix: &Matrix,
) -> Result<Update, String> {
    let mut caps = Vec::new();
    for plugin in admin.plugins().await.map_err(|e| e.to_string())? {
        if !matches!(plugin.state, zenpie_api::PluginState::Active { .. }) {
            continue;
        }
        let Some(ui) = plugin.ui.filter(|ui| ui.nav_slot == "capability") else {
            continue;
        };
        if let Some(slot) = plugin.slots.iter().find(|s| s.cardinality == "exclusive") {
            caps.push(CapabilityPlugin {
                label: ui.label.unwrap_or(plugin.name),
                plugin_id: plugin.id,
                slot: slot.slot.clone(),
                layout: PageLayout::MasterDetail,
            });
        }
    }
    if let Some(id) = host.skills_hub() {
        caps.push(CapabilityPlugin {
            label: "Skills".into(),
            plugin_id: id,
            slot: "skills".into(),
            layout: PageLayout::MasterDetail,
        });
    }
    let agents = host.agent_ids();
    let rows = matrix.rows().await.map_err(|e| e.to_string())?;
    Ok(Update::Snapshot(caps, rows, agents))
}

async fn run(
    mut commands: UnboundedReceiver<MatrixRow>,
    tx: &UnboundedSender<Update>,
) -> Result<(), String> {
    let path = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .with_file_name(format!("zenpied{}", std::env::consts::EXE_SUFFIX));
    let ctl = DaemonCtl::start(&DaemonOptions::new(path))
        .await
        .map_err(|e| e.to_string())?;
    let host = Arc::new(
        LocalHost::open_for_current_user(ctl.dirs().data.clone()).map_err(|e| e.to_string())?,
    );
    host.refresh().await.map_err(|e| e.to_string())?;
    let admin = ctl.admin();
    let matrix = Matrix::new(admin.clone(), Some(host.clone()));
    let mut stream = None;
    loop {
        if stream.is_none() {
            match admin.events().await {
                Ok(s) => stream = Some(s),
                Err(e) => {
                    if tx.send(Update::Error(e.to_string())).is_err() {
                        break;
                    }
                    tokio::select! { _ = tx.closed() => break, _ = tokio::time::sleep(Duration::from_secs(2)) => continue }
                }
            }
        }
        let Some(sse) = &mut stream else { continue };
        tokio::select! {
            _ = tx.closed() => break,
            req = commands.recv() => {
                let Some(row) = req else { break };
                match matrix.set(row.capability, row.assignment.clone()).await {
                    Ok(_) => { let _ = tx.send(Update::Saved(row)); }
                    Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                }
            }
            ev = sse.next() => match ev {
                Some(Ok(e)) if matches!(e.event.as_str(), "hello" | "resync" | "plugin.settings_changed" | "plugin.state_changed") => {
                    let update = snapshot(admin,&host,&matrix).await.unwrap_or_else(Update::Error);
                    if tx.send(update).is_err() { break; }
                }
                Some(Ok(_)) => (),
                _ => { stream = None; }
            }
        }
    }
    Ok(())
}
