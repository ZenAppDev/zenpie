//! 窗口与本机双宿主之间的异步通信。所有网络和插件调用都在后台运行。
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zenpie_agent::{LocalHost, LocalState, Preview};
use zenpie_client::AdminClient;
use zenpie_decl::PageLayout;

use crate::daemonctl::{DaemonCtl, DaemonOptions};
use crate::matrix::{Matrix, MatrixRow};
use crate::plugins::{ApprovalDialogModel, PluginCenter, PluginCenterSnapshot, PluginHost};
use crate::shell::CapabilityPlugin;

#[derive(Debug, Clone)]
pub(crate) struct LiveAgentRow {
    pub(crate) plugin_id: String,
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) active: bool,
    pub(crate) last_snapshot: Option<String>,
}

#[derive(Debug)]
pub(crate) enum Command {
    SaveMatrix(MatrixRow),
    RefreshPlugins {
        mark_seen: bool,
    },
    PreviewUpdate {
        id: String,
        host: PluginHost,
    },
    PreviewInstall {
        id: String,
        source: Option<String>,
        host: PluginHost,
    },
    ConfirmApply {
        dialog: ApprovalDialogModel,
        confirmed_sha256: String,
    },
    Rollback {
        id: String,
        host: PluginHost,
    },
    PlanAgentSync {
        plugin_id: String,
    },
    ApplyAgentSync {
        plugin_id: String,
        preview: Preview,
    },
    RollbackAgentSync {
        plugin_id: String,
        snapshot: String,
    },
}

#[derive(Debug)]
pub(crate) enum Update {
    Snapshot(Vec<CapabilityPlugin>, Vec<MatrixRow>, Vec<String>),
    Saved(MatrixRow),
    Plugins(PluginCenterSnapshot),
    Approval(ApprovalDialogModel),
    Agents(Vec<LiveAgentRow>),
    AgentPreview { plugin_id: String, preview: Preview },
    AgentSynced { plugin_id: String, snapshot: String },
    Notice(String),
    Error(String),
}

pub(crate) fn connect() -> (UnboundedSender<Command>, UnboundedReceiver<Update>) {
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

fn live_agent_rows(host: &LocalHost) -> Vec<LiveAgentRow> {
    host.plugins()
        .into_iter()
        .filter(|p| p.slots.iter().any(|s| s == "agent"))
        .map(|p| LiveAgentRow {
            plugin_id: p.id,
            name: p.name,
            version: p.version,
            active: p.state == LocalState::Active,
            last_snapshot: None,
        })
        .collect()
}

async fn run(
    mut commands: UnboundedReceiver<Command>,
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
    let plugins = PluginCenter::new(
        admin.clone(),
        Some(host.clone()),
        ctl.dirs().data.clone(),
        ctl.dirs().cache.clone(),
    );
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
                let Some(cmd) = req else { break };
                match cmd {
                    Command::SaveMatrix(row) => match matrix.set(row.capability, row.assignment.clone()).await {
                        Ok(_) => { let _ = tx.send(Update::Saved(row)); }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::RefreshPlugins { mark_seen } => match plugins.snapshot(mark_seen).await {
                        Ok(snap) => { let _ = tx.send(Update::Plugins(snap)); }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::PreviewUpdate { id, host: h } => match plugins.preview_update(&id, h).await {
                        Ok(dialog) => { let _ = tx.send(Update::Approval(dialog)); }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::PreviewInstall { id, source, host: h } => match plugins.preview_install(&id, source.as_deref(), h).await {
                        Ok(dialog) => { let _ = tx.send(Update::Approval(dialog)); }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::ConfirmApply { dialog, confirmed_sha256 } => {
                        match plugins.confirm_and_apply(&dialog, &confirmed_sha256).await {
                            Ok(res) => {
                                let msg = if res.applied {
                                    format!("{} 已更新至 v{}", dialog.plugin_id, dialog.to_version)
                                } else {
                                    format!(
                                        "{} 更新失败已回退至 v{}",
                                        dialog.plugin_id,
                                        res.rolled_back.unwrap_or_default()
                                    )
                                };
                                let _ = tx.send(Update::Notice(msg));
                                if let Ok(snap) = plugins.snapshot(false).await {
                                    let _ = tx.send(Update::Plugins(snap));
                                }
                                if let Ok(s) = snapshot(admin, &host, &matrix).await {
                                    let _ = tx.send(s);
                                }
                            }
                            Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                        }
                    }
                    Command::Rollback { id, host: h } => match plugins.rollback(&id, h).await {
                        Ok(ver) => {
                            let _ = tx.send(Update::Notice(format!("{id} 已回退至 v{ver}")));
                            if let Ok(snap) = plugins.snapshot(false).await {
                                let _ = tx.send(Update::Plugins(snap));
                            }
                            if let Ok(s) = snapshot(admin, &host, &matrix).await {
                                let _ = tx.send(s);
                            }
                        }
                        Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                    },
                    Command::PlanAgentSync { plugin_id } => {
                        let agent_id = plugin_id
                            .strip_prefix("agent-")
                            .unwrap_or(&plugin_id)
                            .to_string();
                        let input = serde_json::json!({
                            "gateway_url": ctl.inference_url(),
                            "mcp_url": format!("{}/mcp", ctl.inference_url()),
                        });
                        match host.plan_sync(&plugin_id, &agent_id, input).await {
                            Ok(preview) => {
                                let _ = tx.send(Update::AgentPreview { plugin_id, preview });
                            }
                            Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                        }
                    }
                    Command::ApplyAgentSync { plugin_id, preview } => {
                        let digest = preview.digest.clone();
                        match host.apply(&preview, &digest) {
                            Ok(snap_id) => {
                                let _ = tx.send(Update::AgentSynced {
                                    plugin_id: plugin_id.clone(),
                                    snapshot: snap_id,
                                });
                                let _ = tx.send(Update::Notice(format!("{plugin_id} 配置已原子落盘")));
                            }
                            Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                        }
                    }
                    Command::RollbackAgentSync { plugin_id, snapshot: snap_id } => {
                        match host.rollback(&snap_id) {
                            Ok(()) => {
                                let _ = tx.send(Update::Notice(format!("{plugin_id} 已一键回滚至快照 {snap_id}")));
                            }
                            Err(e) => { let _ = tx.send(Update::Error(e.to_string())); }
                        }
                    }
                }
            }
            ev = sse.next() => match ev {
                Some(Ok(e)) if matches!(
                    e.event.as_str(),
                    "hello"
                        | "resync"
                        | "plugin.settings_changed"
                        | "plugin.state_changed"
                        | "plugin.index_refreshed"
                        | "plugin.updates_checked"
                        | "plugin.updated"
                        | "plugin.rolled_back"
                ) => {
                    let update = snapshot(admin, &host, &matrix).await.unwrap_or_else(Update::Error);
                    if tx.send(update).is_err() { break; }
                    let _ = tx.send(Update::Agents(live_agent_rows(&host)));
                    if let Ok(psnap) = plugins.snapshot(false).await {
                        let _ = tx.send(Update::Plugins(psnap));
                    }
                }
                Some(Ok(_)) => (),
                _ => { stream = None; }
            }
        }
    }
    Ok(())
}
