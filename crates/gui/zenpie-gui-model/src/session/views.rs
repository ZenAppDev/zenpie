use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    AgentPoliciesDto, AgentRowDto, AgentRulesDto, LogFileInfo, ModelPolicyDto, PluginState,
    PluginUiDescribe, StatusView,
};
use zenpie_decl::PageLayout;
use zenpie_x::logging::ClearLogsSummary;
use zenpie_x::ota::UpdateState;

pub use super::runtime_views::{
    push_monitor_views, push_runtime_views, spawn_external_skills_scan,
};
use super::{LiveAgentRow, Update};
use crate::client::AdminClient;
use crate::federation::{DesktopNodeRecord, DesktopNodeStore};
use crate::i18n::{HostKey, host_f, host_t};
use crate::matrix::{Capability, Matrix, MatrixRow};
use crate::shell::CapabilityPlugin;

pub fn active_mcp_plugin_id(plugins: &[zenpie_api::PluginInfo]) -> Option<String> {
    plugins
        .iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. }) && p.slots.iter().any(|s| s.slot == "mcp")
        })
        .map(|p| p.id.clone())
}

pub fn derive_remote_agent_ids(
    rows: &[MatrixRow],
    agent_policies: Option<&AgentPoliciesDto>,
    model_policy: Option<&ModelPolicyDto>,
    plugins: &[zenpie_api::PluginInfo],
) -> Vec<String> {
    let mut ids = HashSet::new();
    let mut insert = |raw: &str| {
        let key = crate::agent_labels::canonical_agent_key(raw);
        if !key.is_empty() && key != "direct" {
            ids.insert(key);
        }
    };
    for row in rows {
        if let zenpie_decl::Targets::Specific { agents } = &row.assignment.targets {
            agents.iter().for_each(|raw| insert(raw));
        }
    }
    if let Some(policies) = agent_policies {
        policies.policies.keys().for_each(|k| insert(k));
    }
    if let Some(mp) = model_policy {
        mp.per_agent_max_context_tokens
            .keys()
            .chain(mp.per_agent_reasoning_effort.keys())
            .for_each(|k| insert(k));
    }
    for plugin in plugins
        .iter()
        .filter(|p| p.slots.iter().any(|s| s.slot == "agent"))
    {
        insert(&plugin.id);
    }
    let mut sorted: Vec<String> = ids.into_iter().collect();
    zenpie_x::sort::sort_by(&mut sorted, |a, b| a.cmp(b));
    sorted
}

pub fn live_agent_row_from_dto(dto: AgentRowDto) -> LiveAgentRow {
    LiveAgentRow {
        plugin_id: dto.plugin_id,
        name: dto.name,
        version: dto.version,
        active: dto.active,
        detected: dto.detected,
        binary_path: dto.binary_path,
        last_snapshot: dto.last_snapshot,
        rules_support: dto.rules_support,
        private_state: dto.private_state,
        policy: dto.policy,
        launch_status: dto.launch_status,
        capabilities: dto.capabilities,
    }
}

pub async fn snapshot(admin: &AdminClient, matrix: &Matrix) -> Result<Update, String> {
    let gw_plugins = admin.plugins().await.map_err(|e| e.to_string())?;
    let active_mcp_id = active_mcp_plugin_id(&gw_plugins);
    let active_skills_id = gw_plugins
        .iter()
        .find(|p| {
            matches!(p.state, PluginState::Active { .. })
                && p.slots.iter().any(|s| s.slot == "skills")
        })
        .map(|p| p.id.clone());
    let mut caps = Vec::new();
    for plugin in gw_plugins
        .iter()
        .filter(|p| matches!(p.state, PluginState::Active { .. }))
    {
        if let Some(ui) = plugin.ui.as_ref().filter(|u| u.nav_slot == "capability")
            && let Some(slot) = plugin.slots.iter().find(|s| s.cardinality == "exclusive")
        {
            caps.push(CapabilityPlugin {
                label: ui.label.clone().unwrap_or_else(|| plugin.name.clone()),
                plugin_id: plugin.id.clone(),
                slot: slot.slot.clone(),
                layout: PageLayout::MasterDetail,
            });
        }
    }
    if let Some(mcp_id) = active_mcp_id
        && !caps.iter().any(|c| c.slot == "mcp")
    {
        caps.push(CapabilityPlugin {
            label: "MCPs".into(),
            plugin_id: mcp_id,
            slot: "mcp".into(),
            layout: PageLayout::MasterDetail,
        });
    }
    if let Some(id) = active_skills_id.clone()
        && !caps.iter().any(|c| c.slot == "skills")
    {
        caps.push(CapabilityPlugin {
            label: host_t(HostKey::MatrixSkills).into(),
            plugin_id: id,
            slot: "skills".into(),
            layout: PageLayout::MasterDetail,
        });
    }
    let (mut rows, reflected_tools) = matrix
        .rows_and_reflected_tools()
        .await
        .map_err(|e| e.to_string())?;
    if active_skills_id.is_none() {
        rows.retain(|r| r.capability != Capability::Skills);
    }
    let agent_rows = admin.agents().await.unwrap_or_default();
    let mut agents: Vec<String> = agent_rows
        .iter()
        .filter(|r| r.detected)
        .map(|r| r.plugin_id.clone())
        .collect();
    if agents.is_empty() {
        let (agent_policies, model_policy) =
            tokio::join!(admin.agent_policies(), admin.model_policy());
        agents = derive_remote_agent_ids(
            &rows,
            agent_policies.ok().as_ref(),
            model_policy.ok().as_ref(),
            &gw_plugins,
        );
    }
    Ok(Update::Snapshot(caps, rows, agents, reflected_tools))
}

pub fn is_gui_log_filename(name: &str) -> bool {
    name.starts_with("zenpie-gui") || name.starts_with("zenpie-tray")
}

pub fn list_gui_log_files(logs_dir: &Path) -> Vec<LogFileInfo> {
    zenpie_x::logging::list_log_files(logs_dir)
        .into_iter()
        .filter(|entry| is_gui_log_filename(&entry.name))
        .map(|entry| LogFileInfo {
            name: entry.name,
            path: entry.path.display().to_string(),
            size_bytes: entry.size_bytes,
            modified_at: entry.modified_at,
        })
        .collect()
}

pub fn read_gui_log_tail(logs_dir: &Path, file: &str, max_lines: usize) -> io::Result<String> {
    if !is_gui_log_filename(file) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            host_t(HostKey::ViewsGuiLogsOnly),
        ));
    }
    zenpie_x::logging::read_log_tail(logs_dir, Path::new(file), max_lines)
}

pub fn clear_gui_log_files(logs_dir: &Path) -> io::Result<ClearLogsSummary> {
    let mut summary = ClearLogsSummary::default();
    if !logs_dir.exists() {
        return Ok(summary);
    }
    let today_suffix = format!(
        ".{}.log",
        zenpie_x::local_time::local_ymd_string(zenpie_x::now_unix_secs())
    );
    for entry in zenpie_x::logging::list_log_files(logs_dir) {
        if !is_gui_log_filename(&entry.name) {
            continue;
        }
        let removed = !entry.name.ends_with(&today_suffix)
            && match fs::remove_file(&entry.path) {
                Ok(()) => true,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(_) => false,
            };
        if removed {
            summary.removed_files += 1;
            summary.freed_bytes = summary.freed_bytes.saturating_add(entry.size_bytes);
        } else if entry.size_bytes > 0
            && OpenOptions::new()
                .write(true)
                .open(&entry.path)
                .and_then(|f| f.set_len(0))
                .is_ok()
        {
            summary.truncated_files += 1;
            summary.freed_bytes = summary.freed_bytes.saturating_add(entry.size_bytes);
        }
    }
    Ok(summary)
}

pub async fn load_gateway_log_files(admin: &AdminClient) -> Vec<LogFileInfo> {
    admin.log_files().await.unwrap_or_default()
}

pub fn open_directory_in_explorer(dir: &Path) -> Result<(), String> {
    let dir_s = dir.display().to_string();
    std::fs::create_dir_all(dir).map_err(|e| {
        let detail = e.to_string();
        host_f(
            HostKey::ViewsCreateDirFailed,
            &[("dir", &dir_s), ("detail", &detail)],
        )
    })?;
    zenpie_x::process::open_path_in_file_manager(dir).map_err(|e| {
        let detail = e.to_string();
        host_f(
            HostKey::ViewsOpenDirFailed,
            &[("dir", &dir_s), ("detail", &detail)],
        )
    })
}

fn parse_status_view_owned(
    mut raw: zenpie_x::json::Value,
    fallback: Option<&StatusView>,
) -> Option<StatusView> {
    if let Some(nested) = raw
        .as_object_mut()
        .filter(|m| {
            m.get("status")
                .is_some_and(zenpie_x::json::Value::is_object)
        })
        .and_then(|m| m.remove("status"))
        && let Ok(view) = zenpie_x::json::from_value::<StatusView>(nested)
        && (view.summary.is_some() || !view.items.is_empty() || !view.notices.is_empty())
    {
        return Some(view);
    }
    if raw.as_object().is_some_and(|obj| {
        ["summary", "items", "notices", "tone"]
            .iter()
            .any(|k| obj.contains_key(*k))
    }) && let Ok(view) = zenpie_x::json::from_value::<StatusView>(raw)
    {
        return Some(view);
    }
    fallback.cloned()
}

pub fn build_plugin_action_call(
    action_id: &str,
    payload: zenpie_x::json::Value,
) -> zenpie_x::json::Value {
    match payload {
        zenpie_x::json::Value::Object(mut map) => {
            map.insert(
                "action".into(),
                zenpie_x::json::Value::String(action_id.to_string()),
            );
            zenpie_x::json::Value::Object(map)
        }
        zenpie_x::json::Value::Null => zenpie_x::json::json!({ "action": action_id }),
        other => zenpie_x::json::json!({ "action": action_id, "payload": other }),
    }
}

pub async fn read_skill_markdown(admin: &AdminClient, skill_id: &str) -> Option<String> {
    admin.remote_skill_markdown(skill_id).await.ok().flatten()
}

pub async fn fetch_plugin_ui(
    admin: &AdminClient,
    plugin_id: &str,
) -> (Option<PluginUiDescribe>, Option<StatusView>, Option<String>) {
    let desc_args = zenpie_x::json::json!({ "module": "default" });
    let render_args = zenpie_x::json::json!({ "module": "default", "query": {} });
    let (describe_res, render_res) = tokio::join!(
        admin.plugin_ui_call(plugin_id, "describe", &desc_args),
        admin.plugin_ui_call(plugin_id, "render-view", &render_args),
    );
    let (describe, desc_err) = match describe_res
        .map_err(|e| e.to_string())
        .and_then(|v| zenpie_x::json::from_value::<PluginUiDescribe>(v).map_err(|e| e.to_string()))
    {
        Ok(d) => (Some(d), None),
        Err(e) => (None, Some(e)),
    };
    let fallback_status = describe.as_ref().and_then(|d| d.status.as_ref());
    let (status_view, render_err) = match render_res {
        Ok(raw) => (parse_status_view_owned(raw, fallback_status), None),
        Err(e) => (fallback_status.cloned(), Some(e.to_string())),
    };
    let error = (describe.is_none() && status_view.is_none())
        .then(|| desc_err.or(render_err))
        .flatten();
    (describe, status_view, error)
}

pub async fn fetch_agent_rows(admin: &AdminClient) -> Vec<LiveAgentRow> {
    let labels = admin.agent_labels().await.unwrap_or_default();
    if !labels.is_empty() {
        crate::agent_labels::sync_from_api_entries(&labels);
    }
    let rows: Vec<LiveAgentRow> = admin
        .agents()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(live_agent_row_from_dto)
        .collect();
    crate::agent_labels::sync_from_live_agent_rows(&rows);
    rows
}

pub fn rules_snapshot_from_dto(dto: AgentRulesDto) -> crate::agent_sync::GlobalRulesSnapshot {
    let bytes = dto.content.len();
    crate::agent_sync::GlobalRulesSnapshot {
        path: PathBuf::from("~/.zenpie/config/AGENTS.md"),
        exists: dto.exists,
        content: dto.content,
        bytes,
    }
}

pub async fn push_global_rules(admin: &AdminClient, tx: &UnboundedSender<Update>) {
    if let Ok(dto) = admin.agent_rules().await {
        let _ = tx.send(Update::GlobalRules(rules_snapshot_from_dto(dto)));
    }
}

pub fn manual_ota_check_feedback(
    label: &str,
    state: &UpdateState,
    auto_downloading: bool,
) -> Option<Update> {
    match state {
        UpdateState::UpToDate => Some(Update::Notice(host_f(
            HostKey::ViewsOtaUpToDate,
            &[("label", label)],
        ))),
        UpdateState::Available(offer) => {
            let kind = if offer.is_prerelease {
                host_t(HostKey::ViewsOtaPrerelease)
            } else {
                host_t(HostKey::ViewsOtaNewVersion)
            };
            let key = if auto_downloading {
                HostKey::ViewsOtaFoundAutoDownload
            } else {
                HostKey::ViewsOtaFoundManual
            };
            Some(Update::Notice(host_f(
                key,
                &[
                    ("label", label),
                    ("kind", kind),
                    ("version", &offer.version),
                ],
            )))
        }
        UpdateState::Failed(err) => Some(Update::Error(host_f(
            HostKey::ViewsOtaCheckFailed,
            &[("label", label), ("detail", err)],
        ))),
        UpdateState::Ready(prep) => Some(Update::Notice(host_f(
            HostKey::ViewsOtaReady,
            &[("label", label), ("version", &prep.version)],
        ))),
        UpdateState::Downloading { version } => Some(Update::Notice(host_f(
            HostKey::ViewsOtaDownloading,
            &[("label", label), ("version", version)],
        ))),
        UpdateState::Applying { version } => Some(Update::Notice(host_f(
            HostKey::ViewsOtaApplying,
            &[("label", label), ("version", version)],
        ))),
        UpdateState::Idle | UpdateState::Checking => None,
    }
}

pub async fn load_managed_nodes(data_dir: PathBuf) -> Vec<DesktopNodeRecord> {
    tokio::task::spawn_blocking(move || {
        DesktopNodeStore::in_data_dir(data_dir)
            .load()
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default()
}
