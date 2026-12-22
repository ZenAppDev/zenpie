use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::client::AdminClient;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_agent::{LocalHost, LocalState};
use zenpie_api::{
    AgentPoliciesDto, AgentRulesDto, AgentSyncPolicyDto, LogFileInfo, ModelPolicyDto, PluginState,
    PluginUiDescribe, StatusView,
};
use zenpie_decl::PageLayout;
use zenpie_x::ota::UpdateState;

pub use super::runtime_views::{
    push_monitor_views, push_runtime_views, push_traces, spawn_external_skills_scan,
};
use super::{LiveAgentRow, OtaSnapshot, Update};
use crate::federation::{DesktopNodeRecord, DesktopNodeStore};
use crate::matrix::{Capability, Matrix, MatrixRow};
use crate::shell::CapabilityPlugin;
use crate::updater::DesktopUpdater;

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
    let mut ids = BTreeSet::new();
    let mut insert = |raw: &str| {
        let key = crate::agent_labels::canonical_agent_key(raw);
        if !key.is_empty() && key != "direct" {
            ids.insert(key);
        }
    };

    for row in rows {
        if let zenpie_decl::Targets::Specific { agents } = &row.assignment.targets {
            for raw in agents {
                insert(raw);
            }
        }
    }
    if let Some(policies) = agent_policies {
        for plugin_id in policies.policies.keys() {
            insert(plugin_id);
        }
    }
    if let Some(mp) = model_policy {
        for key in mp
            .per_agent_max_context_tokens
            .keys()
            .chain(mp.per_agent_reasoning_effort.keys())
        {
            insert(key);
        }
    }
    for plugin in plugins {
        if plugin.slots.iter().any(|s| s.slot == "agent") {
            insert(&plugin.id);
        }
    }
    ids.into_iter().collect()
}

pub async fn snapshot(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    matrix: &Matrix,
) -> Result<Update, String> {
    let gw_plugins = admin.plugins().await.map_err(|e| e.to_string())?;
    let active_mcp_id = active_mcp_plugin_id(&gw_plugins);
    let active_skills_id = if let Some(host) = local_host {
        let id = host.active_skills_plugin();
        if let Some(pid) = id.as_deref() {
            crate::skill_meta::refresh_skill_meta_cache(host.data_dir(), pid);
        }
        id
    } else {
        let active = gw_plugins
            .iter()
            .find(|p| {
                matches!(p.state, PluginState::Active { .. })
                    && p.slots.iter().any(|s| s.slot == "skills")
            })
            .map(|p| p.id.clone());
        let remote_skills_enabled =
            active.is_some() || admin.status().await.is_ok_and(|st| st.skills_enabled);
        if remote_skills_enabled {
            if let Ok(ref resp) = admin.remote_skills().await {
                crate::skill_meta::refresh_remote_skill_meta_cache(resp);
            }
            Some(active.unwrap_or_else(|| "skills".to_string()))
        } else {
            None
        }
    };
    let mut caps = Vec::new();
    for plugin in &gw_plugins {
        if !matches!(plugin.state, PluginState::Active { .. }) {
            continue;
        }
        let Some(ui) = plugin.ui.as_ref().filter(|ui| ui.nav_slot == "capability") else {
            continue;
        };
        if let Some(slot) = plugin.slots.iter().find(|s| s.cardinality == "exclusive") {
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
    if let Some(id) = active_skills_id.clone() {
        caps.push(CapabilityPlugin {
            label: "技能库".into(),
            plugin_id: id,
            slot: "skills".into(),
            layout: PageLayout::MasterDetail,
        });
    }
    let mut agents = local_host
        .map(LocalHost::detected_agent_ids)
        .unwrap_or_default();
    let (mut rows, reflected_tools) = matrix
        .rows_and_reflected_tools()
        .await
        .map_err(|e| e.to_string())?;
    if active_skills_id.is_none() {
        rows.retain(|r| r.capability != Capability::Skills);
    }
    if local_host.is_none() && agents.is_empty() {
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

pub fn merge_log_files(
    remote: Vec<LogFileInfo>,
    local: Vec<zenpie_x::logging::LogFileEntry>,
) -> Vec<LogFileInfo> {
    let mut by_name: BTreeMap<String, LogFileInfo> = BTreeMap::new();
    for item in remote {
        by_name.insert(item.name.clone(), item);
    }
    for entry in local {
        let info = LogFileInfo {
            name: entry.name.clone(),
            path: entry.path.display().to_string(),
            size_bytes: entry.size_bytes,
            modified_at: entry.modified_at,
        };
        match by_name.get_mut(&entry.name) {
            Some(existing) => {
                if info.modified_at > existing.modified_at
                    || (info.modified_at == existing.modified_at
                        && info.size_bytes > existing.size_bytes)
                {
                    *existing = info;
                }
            }
            None => {
                by_name.insert(entry.name, info);
            }
        }
    }
    let mut out: Vec<LogFileInfo> = by_name.into_values().collect();
    out.sort_by(|a, b| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| b.name.cmp(&a.name))
    });
    out
}

pub async fn load_workspace_log_files(
    admin: &AdminClient,
    local_logs_dir: Option<&Path>,
) -> Vec<LogFileInfo> {
    let remote = admin.log_files().await.unwrap_or_default();
    if let Some(logs_dir) = local_logs_dir {
        let dir = logs_dir.to_path_buf();
        let local = tokio::task::spawn_blocking(move || zenpie_x::logging::list_log_files(&dir))
            .await
            .unwrap_or_default();
        merge_log_files(remote, local)
    } else {
        merge_log_files(remote, Vec::new())
    }
}

pub fn list_local_only_log_files(logs_dir: &Path) -> Vec<LogFileInfo> {
    merge_log_files(Vec::new(), zenpie_x::logging::list_log_files(logs_dir))
}

pub fn open_directory_in_explorer(dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("无法创建目录 {}：{e}", dir.display()))?;
    zenpie_x::process::open_path_in_file_manager(dir)
        .map_err(|e| format!("无法打开目录 {}：{e}", dir.display()))
}

#[cfg(test)]
pub fn parse_status_view(
    raw: &serde_json::Value,
    fallback: Option<&StatusView>,
) -> Option<StatusView> {
    parse_status_view_owned(raw.clone(), fallback)
}

fn parse_status_view_owned(
    mut raw: serde_json::Value,
    fallback: Option<&StatusView>,
) -> Option<StatusView> {
    if let Some(nested) = raw
        .as_object_mut()
        .filter(|m| m.get("status").is_some_and(serde_json::Value::is_object))
        .and_then(|m| m.remove("status"))
        && let Ok(view) = zenpie_x::json::from_value::<StatusView>(nested)
        && (view.summary.is_some() || !view.items.is_empty() || !view.notices.is_empty())
    {
        return Some(view);
    }
    if let Some(obj) = raw.as_object() {
        let looks_like_status = obj.contains_key("summary")
            || obj.contains_key("items")
            || obj.contains_key("notices")
            || obj.contains_key("tone");
        if looks_like_status && let Ok(view) = zenpie_x::json::from_value::<StatusView>(raw) {
            return Some(view);
        }
    }
    fallback.cloned()
}

pub fn build_plugin_action_call(action_id: &str, payload: serde_json::Value) -> serde_json::Value {
    match payload {
        serde_json::Value::Object(mut map) => {
            map.insert(
                "action".into(),
                serde_json::Value::String(action_id.to_string()),
            );
            serde_json::Value::Object(map)
        }
        serde_json::Value::Null => serde_json::json!({ "action": action_id }),
        other => serde_json::json!({ "action": action_id, "payload": other }),
    }
}

pub fn resolve_local_ui_fallback_plugin(host: &LocalHost, plugin_id: &str) -> Option<String> {
    if host.has_plugin(plugin_id) {
        Some(plugin_id.to_string())
    } else if plugin_id == "skills" {
        host.active_skills_plugin()
    } else {
        None
    }
}

pub async fn read_skill_markdown(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    skill_id: &str,
    rel_path_hint: Option<&str>,
) -> Option<String> {
    if let Some(h) = local_host {
        h.read_skill_markdown(skill_id, rel_path_hint)
            .ok()
            .flatten()
    } else {
        admin.remote_skill_markdown(skill_id).await.ok().flatten()
    }
}

pub async fn fetch_plugin_ui(
    admin: &AdminClient,
    local_host: Option<&LocalHost>,
    plugin_id: &str,
) -> (Option<PluginUiDescribe>, Option<StatusView>, Option<String>) {
    let local_target = local_host.filter(|h| h.has_plugin(plugin_id));
    let describe_fut = async {
        if let Some(host) = local_target {
            match host
                .ui_call(
                    plugin_id,
                    "describe",
                    serde_json::json!({ "module": "default" }),
                )
                .await
                .map_err(|e| e.to_string())
                .and_then(|v| {
                    zenpie_x::json::from_value::<PluginUiDescribe>(v).map_err(|e| e.to_string())
                }) {
                Ok(d) => Ok(d),
                Err(local_err) => admin
                    .plugin_ui_describe(plugin_id, "default")
                    .await
                    .map_err(|_| local_err),
            }
        } else {
            match admin.plugin_ui_describe(plugin_id, "default").await {
                Ok(d) => Ok(d),
                Err(gw_err) => {
                    if let Some(host) = local_host
                        && let Some(fallback_pid) =
                            resolve_local_ui_fallback_plugin(host, plugin_id)
                    {
                        host.ui_call(
                            &fallback_pid,
                            "describe",
                            serde_json::json!({ "module": "default" }),
                        )
                        .await
                        .map_err(|_| gw_err.to_string())
                        .and_then(|v| {
                            zenpie_x::json::from_value::<PluginUiDescribe>(v)
                                .map_err(|e| e.to_string())
                        })
                    } else {
                        Err(gw_err.to_string())
                    }
                }
            }
        }
    };
    let render_fut = async {
        if let Some(host) = local_target {
            match host
                .ui_call(
                    plugin_id,
                    "render-view",
                    serde_json::json!({ "module": "default", "query": {} }),
                )
                .await
            {
                Ok(v) => Ok(v),
                Err(local_err) => admin
                    .plugin_ui_render_view(plugin_id, "default", &serde_json::json!({}))
                    .await
                    .map_err(|_| local_err.to_string()),
            }
        } else {
            match admin
                .plugin_ui_render_view(plugin_id, "default", &serde_json::json!({}))
                .await
            {
                Ok(v) => Ok(v),
                Err(gw_err) => {
                    if plugin_id == "skills" {
                        Err(gw_err.to_string())
                    } else if let Some(host) = local_host
                        && let Some(fallback_pid) =
                            resolve_local_ui_fallback_plugin(host, plugin_id)
                    {
                        host.ui_call(
                            &fallback_pid,
                            "render-view",
                            serde_json::json!({ "module": "default", "query": {} }),
                        )
                        .await
                        .map_err(|_| gw_err.to_string())
                    } else {
                        Err(gw_err.to_string())
                    }
                }
            }
        }
    };

    let (describe_res, render_res) = tokio::join!(describe_fut, render_fut);

    let (describe, desc_err) = match describe_res {
        Ok(d) => (Some(d), None),
        Err(e) => (None, Some(e)),
    };
    let fallback_status = describe.as_ref().and_then(|d| d.status.as_ref());
    let (status_view, render_err) = match render_res {
        Ok(raw) => (parse_status_view_owned(raw, fallback_status), None),
        Err(e) => (fallback_status.cloned(), Some(e)),
    };
    let error = if describe.is_none() && status_view.is_none() {
        desc_err.or(render_err)
    } else {
        None
    };
    (describe, status_view, error)
}

async fn join_boxed<'a, T>(
    mut futures: Vec<std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>>,
) -> Vec<T> {
    let mut results: Vec<Option<T>> = (0..futures.len()).map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut all_ready = true;
        for (idx, fut) in futures.iter_mut().enumerate() {
            if results[idx].is_none() {
                match fut.as_mut().poll(cx) {
                    std::task::Poll::Ready(val) => results[idx] = Some(val),
                    std::task::Poll::Pending => all_ready = false,
                }
            }
        }
        if all_ready {
            std::task::Poll::Ready(std::mem::take(&mut results).into_iter().flatten().collect())
        } else {
            std::task::Poll::Pending
        }
    })
    .await
}

pub async fn live_agent_rows(
    host: &LocalHost,
    config_dir: &Path,
    data_dir: &Path,
) -> Vec<LiveAgentRow> {
    crate::agent_labels::refresh_from_local_host_async(host).await;
    let states = host.agent_sync_states();
    let detections = host.detect_agents();
    let policies = crate::agent_sync::load_agent_sync_policies(config_dir);
    let global_rules = crate::agent_sync::read_global_rules(config_dir)
        .ok()
        .flatten();
    let plugins_dir = data_dir.join("plugins");
    let agent_plugins: Vec<_> = host
        .plugins()
        .into_iter()
        .filter(|p| p.slots.iter().any(|s| s == "agent"))
        .collect();
    let detect_futures: Vec<_> = agent_plugins
        .iter()
        .filter(|p| p.state == LocalState::Active)
        .map(|p| {
            let pid = p.id.clone();
            Box::pin(async move {
                let res = host.call_agent(&pid, "detect", serde_json::json!({})).await;
                let mcps = res
                    .ok()
                    .and_then(|v| crate::agent_sync::parse_detect_private_mcp_servers(&v));
                (pid, mcps)
            })
                as std::pin::Pin<
                    Box<
                        dyn std::future::Future<Output = (String, Option<Vec<String>>)> + Send + '_,
                    >,
                >
        })
        .collect();
    let detect_mcps: BTreeMap<String, Vec<String>> = join_boxed(detect_futures)
        .await
        .into_iter()
        .filter_map(|(pid, mcps)| mcps.map(|list| (pid, list)))
        .collect();

    let rows: Vec<LiveAgentRow> = agent_plugins
        .into_iter()
        .map(|p| {
            let (detected, binary_path) = detections.get(&p.id).cloned().unwrap_or((false, None));
            let sync_state = states.get(&p.id);
            let last_snapshot = sync_state.map(|s| s.last_snapshot_id.clone());
            let capabilities = crate::agent_labels::capabilities_for(&p.id);
            let rules_support = crate::agent_sync::resolve_rules_support(
                &plugins_dir,
                &p.id,
                &capabilities.rules_paths,
            );
            let policy = policies.get(&p.id).cloned().unwrap_or_default();
            let private_state = crate::agent_sync::inspect_agent_private_state_with_context(
                &plugins_dir,
                &p.id,
                crate::agent_sync::AgentPrivateInspectContext {
                    detect_private_mcp: detect_mcps.get(&p.id).map(Vec::as_slice),
                    global_rules: global_rules.as_deref(),
                    managed_files_sha256: sync_state.map(|s| &s.managed_files_sha256),
                    full_takeover_rules_synced: policy.mode
                        == crate::agent_sync::AgentOwnershipMode::FullTakeover
                        && policy.sync_rules
                        && last_snapshot.is_some(),
                    rules_paths: (!capabilities.rules_paths.is_empty())
                        .then_some(capabilities.rules_paths.as_slice()),
                },
            );
            let launch_status =
                crate::agent_sync::inspect_agent_launch_ui_status(host, data_dir, &p.id);
            LiveAgentRow {
                plugin_id: p.id,
                name: p.name,
                version: p.version,
                active: p.state == LocalState::Active,
                detected,
                binary_path,
                last_snapshot,
                rules_support,
                private_state,
                policy,
                launch_status,
                capabilities,
            }
        })
        .collect();
    crate::agent_labels::sync_from_live_agent_rows(&rows);
    rows
}

pub fn push_global_rules(config_dir: &Path, tx: &UnboundedSender<Update>) {
    if let Ok(snap) = crate::agent_sync::load_global_rules_snapshot(config_dir) {
        let _ = tx.send(Update::GlobalRules(snap));
    }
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

pub fn policy_from_dto(dto: &AgentSyncPolicyDto) -> crate::agent_sync::AgentSyncPolicy {
    let mode = match dto.mode.trim().to_ascii_lowercase().as_str() {
        "private" => crate::agent_sync::AgentOwnershipMode::Private,
        "merge" => crate::agent_sync::AgentOwnershipMode::Merge,
        "full_takeover" => crate::agent_sync::AgentOwnershipMode::FullTakeover,
        _ => crate::agent_sync::AgentOwnershipMode::default(),
    };
    crate::agent_sync::AgentSyncPolicy {
        mode,
        sync_models: dto.sync_models,
        sync_mcp: dto.sync_mcp,
        sync_skills: dto.sync_skills,
        sync_rules: dto.sync_rules,
        default_model: dto.default_model.clone(),
        reasoning_effort: dto.reasoning_effort.clone(),
        hidden_models: dto.hidden_models.clone(),
        picked_models: dto.picked_models.clone(),
        tier_rows_hidden: dto.tier_rows_hidden,
        yolo_mode: dto.yolo_mode,
        commit_attribution: dto.commit_attribution.clone(),
        tier_models: dto.tier_models.clone(),
    }
}

pub fn policy_to_dto(policy: &crate::agent_sync::AgentSyncPolicy) -> AgentSyncPolicyDto {
    AgentSyncPolicyDto {
        mode: policy.mode.as_plan_str().to_string(),
        sync_models: policy.sync_models,
        sync_mcp: policy.sync_mcp,
        sync_skills: policy.sync_skills,
        sync_rules: policy.sync_rules,
        default_model: policy.default_model.clone(),
        reasoning_effort: policy.reasoning_effort.clone(),
        hidden_models: policy.hidden_models.clone(),
        picked_models: policy.picked_models.clone(),
        tier_rows_hidden: policy.tier_rows_hidden,
        yolo_mode: policy.yolo_mode,
        commit_attribution: policy.commit_attribution.clone(),
        tier_models: policy.tier_models.clone(),
    }
}

pub async fn push_remote_global_rules(admin: &AdminClient, tx: &UnboundedSender<Update>) {
    if let Ok(dto) = admin.agent_rules().await {
        let _ = tx.send(Update::GlobalRules(rules_snapshot_from_dto(dto)));
    }
}

pub async fn remote_agent_rows(
    admin: &AdminClient,
    host: &LocalHost,
    data_dir: &Path,
) -> Vec<LiveAgentRow> {
    crate::agent_labels::refresh_from_local_host_async(host).await;
    let policies_dto: AgentPoliciesDto = admin.agent_policies().await.unwrap_or_default();
    let plugins_dir = data_dir.join("plugins");
    let mut rows = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for p in host
        .plugins()
        .into_iter()
        .filter(|p| p.slots.iter().any(|s| s == "agent"))
    {
        seen.insert(p.id.clone());
        let policy = policies_dto
            .policies
            .get(&p.id)
            .map(policy_from_dto)
            .unwrap_or_default();
        let capabilities = crate::agent_labels::capabilities_for(&p.id);
        rows.push(LiveAgentRow {
            rules_support: crate::agent_sync::resolve_rules_support(
                &plugins_dir,
                &p.id,
                &capabilities.rules_paths,
            ),
            private_state: crate::agent_sync::AgentPrivateState::default(),
            plugin_id: p.id,
            name: p.name,
            version: p.version,
            active: p.state == LocalState::Active,
            detected: p.state == LocalState::Active,
            binary_path: None,
            last_snapshot: None,
            policy,
            launch_status: None,
            capabilities,
        });
    }
    for (plugin_id, dto) in &policies_dto.policies {
        if seen.insert(plugin_id.clone()) {
            let capabilities = crate::agent_labels::capabilities_for(plugin_id);
            rows.push(LiveAgentRow {
                plugin_id: plugin_id.clone(),
                name: plugin_id.clone(),
                version: String::new(),
                active: true,
                detected: true,
                binary_path: None,
                last_snapshot: None,
                rules_support: crate::agent_sync::resolve_rules_support(
                    &plugins_dir,
                    plugin_id,
                    &capabilities.rules_paths,
                ),
                private_state: crate::agent_sync::AgentPrivateState::default(),
                policy: policy_from_dto(dto),
                launch_status: None,
                capabilities,
            });
        }
    }
    crate::agent_labels::sync_from_live_agent_rows(&rows);
    rows
}

pub fn ota_snapshot(updater: &DesktopUpdater) -> OtaSnapshot {
    OtaSnapshot {
        prefs: updater.prefs().clone(),
        state: updater.state().clone(),
        status: updater.status().clone(),
        topbar_hint: updater.topbar_hint(),
        auto_disabled: DesktopUpdater::auto_disabled(),
    }
}

pub fn session_autostart_config(exe: &Path) -> zenpie_x::autostart::AutostartConfig {
    crate::win_install::autostart_desktop_config(exe)
}

pub fn manual_ota_check_feedback(state: &UpdateState, auto_downloading: bool) -> Option<Update> {
    match state {
        UpdateState::UpToDate => Some(Update::Notice(format!(
            "当前已是最新版本 v{}",
            env!("CARGO_PKG_VERSION")
        ))),
        UpdateState::Available(offer) => {
            let label = if offer.is_prerelease {
                "预发布版本"
            } else {
                "新版本"
            };
            Some(Update::Notice(if auto_downloading {
                format!("发现{label} v{}，正在后台自动下载…", offer.version)
            } else {
                format!("发现{label} v{}，可前往设置页下载更新", offer.version)
            }))
        }
        UpdateState::Failed(err) => Some(Update::Error(format!("检查更新失败：{err}"))),
        UpdateState::Ready(prep) => Some(Update::Notice(format!(
            "更新包 v{} 已校验就绪，点击「立即重启更新」应用",
            prep.version
        ))),
        UpdateState::Downloading { version } => {
            Some(Update::Notice(format!("正在下载并校验更新 v{version}…")))
        }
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
