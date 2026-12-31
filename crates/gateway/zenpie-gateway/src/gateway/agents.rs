pub(crate) mod autosync;
pub(crate) mod labels;
pub mod sync;

use std::sync::Arc;

use axum::http::StatusCode;
use zenpie_agent::{ChangeGroup, ChangeKind, LocalState};
use zenpie_api::{
    AgentContextCapRequest, AgentFileChangeDto, AgentLabelEntry, AgentLaunchCmdResponse,
    AgentPreviewChangesRequest, AgentPreviewChangesResponse, AgentProbePendingRequest,
    AgentProbePendingResponse, AgentRollbackRequest, AgentRollbackResponse, AgentRowDto,
    AgentSyncPolicy, SaveAgentPolicyResponse,
};
use zenpie_x::json::json;

use self::sync::{
    AgentOwnershipMode, ManualLaunchCommandInput, build_manual_launch_command,
    capture_takeover_baseline_if_needed, clear_takeover_baseline, inspect_agent_launch_ui_status,
    inspect_agent_private_state, load_agent_sync_policies, plan_agent_stop_takeover,
    plan_agent_sync_unattended, preview_agent_changes, probe_agent_sync_has_changes,
    prune_agent_keys_for_plugin, resolve_rules_support, save_agent_sync_policy,
};
use super::Shared;
use super::admin::AdminError;
use super::admin::rpc::{DispatchMatch, RpcRequest, RpcResult, finish_admin};
use crate::gateway::Json;

fn local_inference_url(s: &Shared) -> String {
    let addr = super::lock(&s.inference_addr);
    if addr.is_empty() {
        format!("http://127.0.0.1:{}", zenpie_api::DEFAULT_INFERENCE_PORT)
    } else if addr.starts_with("http://") || addr.starts_with("https://") {
        addr.clone()
    } else {
        format!("http://{addr}")
    }
}

pub(crate) fn build_agent_rows(s: &Shared) -> Vec<AgentRowDto> {
    let policies = load_agent_sync_policies(&s.dirs.config);
    let Some(host) = s.local_host.as_ref() else {
        return policies
            .into_iter()
            .map(|(plugin_id, policy)| AgentRowDto {
                name: labels::resolve_agent_label(&plugin_id),
                plugin_id,
                policy,
                ..AgentRowDto::default()
            })
            .collect();
    };
    let plugins_dir = s.dirs.plugins();
    let sync_states = host.agent_sync_states();
    let mut rows = Vec::new();
    for p in host
        .plugins()
        .into_iter()
        .filter(|p| p.slots.iter().any(|sl| sl == "agent"))
    {
        let active = p.state == LocalState::Active;
        let (detected, binary_path) = host.detect_agent_binary(&p.id);
        let sync_rec = sync_states.get(&p.id);
        let last_snapshot = sync_rec
            .map(|r| r.last_snapshot_id.clone())
            .filter(|v| !v.is_empty());
        let policy = policies.get(&p.id).cloned().unwrap_or_default();
        let caps = labels::capabilities_for(&p.id);
        let rules_support = resolve_rules_support(&plugins_dir, &p.id, &caps.rules_paths);
        let private_state = inspect_agent_private_state(&plugins_dir, &p.id);
        let launch_status = inspect_agent_launch_ui_status(host, &s.dirs.data, &p.id);
        let name = labels::resolve_agent_label_with_fallback(
            &p.id,
            p.ui_label.as_deref().unwrap_or(&p.name),
        );
        let synced = last_snapshot.is_some();
        rows.push(AgentRowDto {
            plugin_id: p.id,
            name,
            version: p.version,
            active,
            detected,
            binary_path,
            last_snapshot,
            rules_support,
            private_state,
            policy,
            launch_status,
            capabilities: caps,
            icon_svg: p.icon_svg,
            synced,
        });
    }
    zenpie_x::sort::sort_by(&mut rows, |a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
    });
    rows
}

pub(crate) fn build_agent_labels(s: &Shared) -> Vec<AgentLabelEntry> {
    if let Some(host) = s.local_host.as_ref() {
        labels::sync_from_local_host(host);
    }
    labels::to_api_entries()
}

#[inline(never)]
pub(crate) async fn dispatch_admin(method: &str, segs: &[&str], req: &RpcRequest) -> DispatchMatch {
    match segs {
        ["agents"] => match method {
            "GET" => DispatchMatch::Handled(list_agents(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["agents", "redetect"] => match method {
            "POST" => DispatchMatch::Handled(redetect_agents(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["agents", "labels"] => match method {
            "GET" => DispatchMatch::Handled(list_agent_labels(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["agents", plugin_id, "policy"] => match method {
            "PUT" => DispatchMatch::Handled(save_policy(plugin_id, req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["agents", plugin_id, "probe-pending"] => match method {
            "POST" => DispatchMatch::Handled(probe_pending(plugin_id, req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["agents", plugin_id, "preview-changes"] => match method {
            "POST" => DispatchMatch::Handled(preview_changes(plugin_id, req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["agents", plugin_id, "rollback"] => match method {
            "POST" => DispatchMatch::Handled(rollback_agent(plugin_id, req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["agents", plugin_id, "launch-cmd"] => match method {
            "GET" => DispatchMatch::Handled(launch_cmd(plugin_id, req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["agents", agent_id, "context-cap"] => match method {
            "PUT" => DispatchMatch::Handled(set_context_cap(agent_id, req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        _ => DispatchMatch::NotFound,
    }
}

async fn list_agents(req: &RpcRequest) -> RpcResult {
    finish_admin(Ok(Json(build_agent_rows(&req.shared()))))
}

async fn redetect_agents(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let host = s.require_local_host(req.peer_locality)?;
    let h = Arc::clone(&host);
    let _ = tokio::task::spawn_blocking(move || h.redetect_agents()).await;
    let rows = build_agent_rows(&s);
    s.emit("agents.updated", json!({"redetected": true}));
    finish_admin(Ok(Json(rows)))
}

async fn list_agent_labels(req: &RpcRequest) -> RpcResult {
    finish_admin(Ok(Json(build_agent_labels(&req.shared()))))
}

async fn save_policy(plugin_id: &str, req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let host = s.require_local_host(req.peer_locality)?;
    let policy: AgentSyncPolicy = req.json()?;
    let saved = save_agent_sync_policy(&s.dirs.config, plugin_id, policy.clone())
        .map_err(|e| AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e))?;
    let _ = saved;
    let mut snapshot = None;
    let mut notice = "已保存工具同步策略".to_string();
    {
        let _guard = s.agent_autosync_lock.lock().await;
        let inf_url = local_inference_url(&s);
        if policy.mode == AgentOwnershipMode::Private {
            if let Ok(preview) =
                plan_agent_stop_takeover(&host, &s.dirs.data, plugin_id, None, None).await
            {
                if !preview.is_empty() {
                    let digest = preview.digest.clone();
                    if let Ok(snap) = host.apply(&preview, &digest) {
                        snapshot = Some(snap);
                        let _ = host.clear_applied_fields(plugin_id);
                        clear_takeover_baseline(&s.dirs.data, plugin_id);
                        notice = "已停止接管并恢复原有配置".into();
                    }
                } else {
                    let _ = host.clear_applied_fields(plugin_id);
                    clear_takeover_baseline(&s.dirs.data, plugin_id);
                }
            }
        } else {
            match plan_agent_sync_unattended(
                &s,
                &host,
                &s.dirs.config,
                &s.dirs.data,
                &inf_url,
                plugin_id,
                &policy,
            )
            .await
            {
                Ok(preview) if !preview.is_empty() => {
                    let _ = capture_takeover_baseline_if_needed(&s.dirs.data, plugin_id, &preview);
                    let digest = preview.digest.clone();
                    match host.apply(&preview, &digest) {
                        Ok(snap) => {
                            let _ = prune_agent_keys_for_plugin(&s, &host, &s.dirs.data, plugin_id)
                                .await;
                            snapshot = Some(snap);
                            notice = "已保存并同步到本机 AI 工具".into();
                        }
                        Err(e) => {
                            notice = format!("策略已保存，但应用同步失败：{e}");
                        }
                    }
                }
                Ok(preview) => {
                    let _ = host.record_applied_fields(plugin_id, &preview.applied_fields);
                    notice = "策略已保存，当前配置已是最新".into();
                }
                Err(e) => {
                    notice = format!("策略已保存，但生成同步计划失败：{e}");
                }
            }
        }
    }
    let rows = build_agent_rows(&s);
    s.emit("agent_policies.updated", json!({"plugin_id": plugin_id}));
    s.emit("agents.updated", json!({"plugin_id": plugin_id}));
    finish_admin(Ok(Json(SaveAgentPolicyResponse {
        rows,
        snapshot,
        notice,
    })))
}

async fn probe_pending(plugin_id: &str, req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let host = s.require_local_host(req.peer_locality)?;
    let body: AgentProbePendingRequest = req.json()?;
    let inf_url = local_inference_url(&s);
    let has_changes = probe_agent_sync_has_changes(
        &s,
        &host,
        &s.dirs.config,
        &s.dirs.data,
        &inf_url,
        plugin_id,
        &body.policy,
    )
    .await
    .map_err(|e| AdminError::new(StatusCode::BAD_REQUEST, "probe_error", e))?;
    finish_admin(Ok(Json(AgentProbePendingResponse { has_changes })))
}

async fn preview_changes(plugin_id: &str, req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let host = s.require_local_host(req.peer_locality)?;
    let body: AgentPreviewChangesRequest = req.json()?;
    let _guard = s.agent_autosync_lock.lock().await;
    let inf_url = local_inference_url(&s);
    let preview = preview_agent_changes(
        &s,
        &host,
        &s.dirs.config,
        &s.dirs.data,
        &inf_url,
        plugin_id,
        &body.policy,
        body.applied,
    )
    .await
    .map_err(|e| AdminError::new(StatusCode::BAD_REQUEST, "preview_error", e))?;
    let changes = preview
        .changes
        .into_iter()
        .map(|c| {
            let kind = match c.kind() {
                ChangeKind::Create => "create",
                ChangeKind::Update => "update",
                ChangeKind::Delete => "delete",
            }
            .to_string();
            let skill = match c.group {
                ChangeGroup::Skill { skill, .. } => Some(skill),
                ChangeGroup::Config => None,
            };
            AgentFileChangeDto {
                path: c.path,
                kind,
                before: c.before,
                after: c.after,
                skill,
                is_binary: c.is_binary,
            }
        })
        .collect();
    finish_admin(Ok(Json(AgentPreviewChangesResponse {
        agent: preview.agent,
        changes,
    })))
}

async fn rollback_agent(plugin_id: &str, req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let host = s.require_local_host(req.peer_locality)?;
    let body: AgentRollbackRequest = req.json()?;
    let snap = body.snapshot;
    let h = Arc::clone(&host);
    tokio::task::spawn_blocking(move || h.rollback(&snap))
        .await
        .map_err(|e| AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string()))?
        .map_err(|e| AdminError::new(StatusCode::BAD_REQUEST, "rollback_error", e.to_string()))?;
    let rows = build_agent_rows(&s);
    s.emit(
        "agents.updated",
        json!({"plugin_id": plugin_id, "rollback": true}),
    );
    finish_admin(Ok(Json(AgentRollbackResponse {
        rows,
        notice: "已回滚到上次快照".into(),
    })))
}

async fn launch_cmd(plugin_id: &str, req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let _ = s.require_local_host(req.peer_locality)?;
    let agent_id = labels::canonical_agent_key(plugin_id);
    let display_name = labels::resolve_agent_label(plugin_id);
    let exe = std::env::current_exe().ok();
    let in_path = exe.as_deref().is_some_and(|e| {
        zenpie_x::cli_install::inspect(zenpie_x::cli_install::GATEWAY_CLI_NAME, Some(e)).dir_in_path
    });
    let command = build_manual_launch_command(ManualLaunchCommandInput {
        agent_id: &agent_id,
        zenpie_exe: exe.as_deref(),
        zenpie_in_path: in_path,
        is_windows: cfg!(target_os = "windows"),
    })
    .map_err(|e| AdminError::new(StatusCode::BAD_REQUEST, "launch_cmd_error", e))?;
    finish_admin(Ok(Json(AgentLaunchCmdResponse {
        display_name,
        command,
    })))
}

async fn set_context_cap(agent_id: &str, req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let body: AgentContextCapRequest = req.json()?;
    let key = zenpie_api::canonical_agent_policy_key(agent_id);
    if key.is_empty() {
        return Err(AdminError::new(
            StatusCode::BAD_REQUEST,
            "invalid_input",
            "Agent 标识不能为空",
        ));
    }
    let mut edit = s.begin_config_edit("models.policy_updated");
    match body.cap {
        Some(v) if v > 0 => {
            edit.config
                .model_policy
                .per_agent_max_context_tokens
                .insert(key.clone(), v);
        }
        _ => {
            edit.config
                .model_policy
                .per_agent_max_context_tokens
                .remove(&key);
        }
    }
    edit.commit()?;
    s.emit("models.policy_updated", json!({"agent_id": key}));
    finish_admin(Ok(Json(json!({"ok": true}))))
}
