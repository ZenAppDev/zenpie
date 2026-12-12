//! `DesktopModel` 内部基线对齐、Live 数据摄取、路由转换与演示预览构造辅助方法。

use std::collections::BTreeMap;
use std::path::PathBuf;

use zenpie_agent::{FileChange, Preview};
use zenpie_api::RequestTrace;

use super::DesktopModel;
use super::helpers::{push_unique, trace_row_to_request_trace};
use crate::demo::{DemoAgent, PendingAssignmentChange, PendingChangeKind, normalize_agent_id};
use crate::federation::TraceRow;
use crate::matrix::{Capability, MatrixRow};
use crate::orrery::math::{NodeStatus, RouteRequest};
use crate::session::LiveAgentRow;

impl DesktopModel {
    pub(in crate::ui) fn ingest_live_agents(&mut self, rows: Vec<LiveAgentRow>) {
        let existing_meta: BTreeMap<String, (Option<String>, bool)> = self
            .agents
            .iter()
            .map(|a| (a.plugin_id.clone(), (a.config_path.clone(), a.pending_sync)))
            .collect();

        self.agents = rows
            .into_iter()
            .map(|row| {
                let agent_id = normalize_agent_id(&row.plugin_id);
                let (config_path, pending_sync) = existing_meta
                    .get(&row.plugin_id)
                    .cloned()
                    .unwrap_or((None, false));
                DemoAgent {
                    agent_id,
                    plugin_id: row.plugin_id,
                    name: row.name,
                    version: row.version,
                    active: row.active,
                    last_snapshot: row.last_snapshot,
                    rules_support: row.rules_support,
                    private_state: row.private_state,
                    policy: row.policy,
                    config_path,
                    pending_sync,
                }
            })
            .collect();

        self.default_agent_order = self.agents.iter().map(|a| a.agent_id.clone()).collect();
        self.apply_prefs_agent_order();

        // 若当前选中项已失效或未选中，自动落到首个已接管 Agent（或首个 Agent）
        let valid_selection = self
            .selected_agent_id
            .as_deref()
            .is_some_and(|id| self.agents.iter().any(|a| a.agent_id == id));
        if !valid_selection {
            self.selected_agent_id = self
                .agents
                .iter()
                .find(|a| a.is_managed())
                .or_else(|| self.agents.first())
                .map(|a| a.agent_id.clone());
        }

        self.seed_missing_synced_baselines();
        self.recompute_pending_assignments();
    }

    pub(in crate::ui) fn ingest_live_trace_rows(
        &mut self,
        rows: Vec<TraceRow>,
    ) -> Vec<RouteRequest> {
        let raw_traces: Vec<RequestTrace> = rows.iter().map(trace_row_to_request_trace).collect();
        let mut new_routes = Vec::new();
        for trace in &raw_traces {
            if self.seen_trace_ids.insert(trace.request_id.clone()) {
                let seq = self.next_route_seq;
                self.next_route_seq += 1;
                if let Some(req) = self.trace_to_route_request(seq, trace) {
                    new_routes.push(req);
                }
            }
        }
        self.trace_rows = rows;
        self.raw_traces = raw_traces;
        new_routes
    }

    pub(in crate::ui) fn upsert_matrix_row(&mut self, row: MatrixRow) {
        if let Some(existing) = self
            .matrix_rows
            .iter_mut()
            .find(|r| r.capability == row.capability && r.assignment.id == row.assignment.id)
        {
            *existing = row;
        } else {
            self.matrix_rows.push(row);
        }
    }

    pub(in crate::ui) fn seed_missing_synced_baselines(&mut self) {
        for agent in &self.agents {
            let norm = normalize_agent_id(&agent.agent_id);
            self.synced_policies
                .entry(norm.clone())
                .or_insert_with(|| agent.policy.clone());
            self.synced_rules_by_agent
                .entry(norm.clone())
                .or_insert_with(|| self.global_rules.content.clone());
            for row in &self.matrix_rows {
                if row
                    .assignment
                    .id
                    .starts_with(crate::matrix::REMOTE_SKILL_PREFIX)
                {
                    continue;
                }
                if !self
                    .eligibility
                    .check(&norm, row.capability, &row.assignment.id)
                    .is_eligible()
                {
                    continue;
                }
                let key = (norm.clone(), row.capability, row.assignment.id.clone());
                self.synced_assignments
                    .entry(key)
                    .or_insert_with(|| row.assignment.visible_to(Some(&norm)));
            }
        }
    }

    pub(in crate::ui) fn mark_agent_synced_baseline(
        &mut self,
        norm_agent: &str,
        snapshot: Option<String>,
    ) {
        for row in &self.matrix_rows {
            if !self
                .eligibility
                .check(norm_agent, row.capability, &row.assignment.id)
                .is_eligible()
            {
                continue;
            }
            let desired = row.assignment.visible_to(Some(norm_agent));
            self.synced_assignments.insert(
                (
                    norm_agent.to_string(),
                    row.capability,
                    row.assignment.id.clone(),
                ),
                desired,
            );
        }
        if let Some(agent) = self.agents.iter_mut().find(|a| a.agent_id == norm_agent) {
            if let Some(snap) = snapshot {
                agent.last_snapshot = Some(snap);
            }
            agent.pending_sync = false;
            self.synced_policies
                .insert(norm_agent.to_string(), agent.policy.clone());
        }
        self.synced_rules_by_agent
            .insert(norm_agent.to_string(), self.global_rules.content.clone());
    }

    pub(in crate::ui) fn recompute_pending_assignments(&mut self) {
        let mut pending = Vec::new();
        for agent in &self.agents {
            if !agent.is_managed() {
                continue;
            }
            let norm = normalize_agent_id(&agent.agent_id);
            for row in &self.matrix_rows {
                if row
                    .assignment
                    .id
                    .starts_with(crate::matrix::REMOTE_SKILL_PREFIX)
                {
                    continue;
                }
                if !self
                    .eligibility
                    .check(&norm, row.capability, &row.assignment.id)
                    .is_eligible()
                {
                    continue;
                }
                let desired = row.assignment.visible_to(Some(&norm));
                let key = (norm.clone(), row.capability, row.assignment.id.clone());
                let synced = self
                    .synced_assignments
                    .get(&key)
                    .copied()
                    .unwrap_or(desired);
                if desired != synced {
                    pending.push(PendingAssignmentChange {
                        agent_id: norm.clone(),
                        capability: row.capability,
                        tool_id: row.assignment.id.clone(),
                        kind: if desired {
                            PendingChangeKind::Write
                        } else {
                            PendingChangeKind::Remove
                        },
                    });
                }
            }
        }
        self.pending_assignments = pending;

        for agent in &mut self.agents {
            if !agent.is_managed() {
                agent.pending_sync = false;
                continue;
            }
            let has_assignment_diff = self
                .pending_assignments
                .iter()
                .any(|p| p.agent_id == agent.agent_id);
            if has_assignment_diff {
                agent.pending_sync = true;
            }
        }
    }

    pub(super) fn pools_for_agent(&self, agent: &DemoAgent) -> Vec<String> {
        if !agent.is_managed() {
            return Vec::new();
        }
        let mut pools = Vec::new();
        if let Some(model) = agent
            .policy
            .default_model
            .as_deref()
            .or(self.router_config.default_route.as_deref())
        {
            for pool in self.pools_for_model(model) {
                push_unique(&mut pools, &pool);
            }
        }
        // 补充来自近期真实追踪的路由池，确保实时路由切换立刻反映在天体仪上
        for trace in &self.raw_traces {
            if trace
                .agent
                .as_deref()
                .is_some_and(|a| normalize_agent_id(a) == agent.agent_id)
            {
                for hop in &trace.hops {
                    if hop.target == "provider"
                        && let Some(prov) = hop.provider.as_deref()
                        && self.keypools.iter().any(|kp| kp.pool == prov)
                    {
                        push_unique(&mut pools, prov);
                    }
                }
            }
        }
        pools
    }

    pub(super) fn enabled_tool_ids_for_agent(&self, agent: &DemoAgent) -> Vec<String> {
        if !agent.is_managed() {
            return Vec::new();
        }
        let mcp_on = self.is_mcp_enabled() && agent.policy.sync_mcp;
        let skills_on = self.is_skills_enabled() && agent.policy.sync_skills;

        self.matrix_rows
            .iter()
            .filter(|row| {
                let cap_on = match row.capability {
                    Capability::Mcp => mcp_on,
                    Capability::Skills => skills_on,
                };
                cap_on
                    && !crate::matrix::is_disabled_plugin_tool_row(row)
                    && self
                        .eligibility
                        .check(&agent.agent_id, row.capability, &row.assignment.id)
                        .is_eligible()
                    && row.assignment.visible_to(Some(&agent.agent_id))
            })
            .map(|row| row.assignment.id.clone())
            .collect()
    }

    pub(super) fn trace_to_route_request(
        &self,
        id: u64,
        trace: &RequestTrace,
    ) -> Option<RouteRequest> {
        let agent_id = normalize_agent_id(trace.agent.as_deref()?);
        if agent_id.is_empty() {
            return None;
        }
        let mut pool_id: Option<String> = None;
        let mut tool_id: Option<String> = None;
        let mut status = NodeStatus::Neutral;

        for hop in &trace.hops {
            if hop.status == Some(429) {
                status = NodeStatus::Warn;
            } else if hop.status.is_some_and(|s| s >= 500 || s == 401 || s == 403)
                && status != NodeStatus::Warn
            {
                status = NodeStatus::Err;
            }
            if hop.target == "provider"
                && let Some(prov) = hop.provider.as_deref()
                && !prov.is_empty()
            {
                pool_id = Some(prov.to_string());
            } else if hop.target == "mcp"
                && let Some(raw_tool) = hop.model.as_deref()
            {
                let base_tool = raw_tool.split('/').next().unwrap_or(raw_tool);
                if !base_tool.is_empty() {
                    tool_id = Some(base_tool.to_string());
                }
            }
        }

        if trace.kind == "mcp" && tool_id.is_none() {
            tool_id = trace.model.clone();
        }
        let resolved_pool = pool_id.or_else(|| {
            self.find_agent(&agent_id)
                .and_then(|a| self.pools_for_agent(a).into_iter().next())
        })?;

        Some(RouteRequest {
            id,
            agent_id,
            pool_id: resolved_pool,
            tool_id,
            status,
        })
    }

    pub(in crate::ui) fn build_demo_preview(&self, agent: &DemoAgent, is_unsync: bool) -> Preview {
        let pending_for_agent: Vec<&PendingAssignmentChange> = self
            .pending_assignments
            .iter()
            .filter(|p| p.agent_id == agent.agent_id)
            .collect();

        // 若为同步预览、有预置夹具且没有新增超出夹具的分配差异，优先复用高保真夹具并附动态变更
        if !is_unsync
            && pending_for_agent.is_empty()
            && let Some(preset) = self.demo_previews.get(&agent.plugin_id)
        {
            return preset.clone();
        }

        let config_path = agent
            .config_path
            .clone()
            .unwrap_or_else(|| format!("~/.config/{}/settings.json", agent.agent_id));
        let real_path = PathBuf::from(config_path.replace('~', "/Users/demo"));

        let mut changes = Vec::new();

        if is_unsync {
            let before = format!(
                "{{\n  \"mode\": \"{}\",\n  \"mcpServers\": {{\n    \"zenpie\": {{\n      \"url\": \"http://127.0.0.1:3625/mcp\"\n    }}\n  }}\n}}\n",
                agent.policy.mode.as_plan_str()
            );
            let after = "{\n  \"mcpServers\": {}\n}\n".to_string();
            changes.push(FileChange {
                path: config_path,
                real: real_path,
                before: Some(before),
                after: Some(after),
            });
        } else {
            let mut before_tools = Vec::new();
            let mut after_tools = Vec::new();
            for row in &self.matrix_rows {
                if !self
                    .eligibility
                    .check(&agent.agent_id, row.capability, &row.assignment.id)
                    .is_eligible()
                {
                    continue;
                }
                let key = (
                    agent.agent_id.clone(),
                    row.capability,
                    row.assignment.id.clone(),
                );
                let desired = row.assignment.visible_to(Some(&agent.agent_id));
                let synced = self
                    .synced_assignments
                    .get(&key)
                    .copied()
                    .unwrap_or(desired);
                if synced {
                    before_tools.push(row.assignment.id.clone());
                }
                if desired {
                    after_tools.push(row.assignment.id.clone());
                }
            }

            let model_name = agent
                .policy
                .default_model
                .as_deref()
                .unwrap_or("claude-sonnet-4-6");
            let before_json = format!(
                "{{\n  \"mode\": \"{}\",\n  \"defaultModel\": \"{model_name}\",\n  \"zenpieTools\": {:?}\n}}\n",
                agent.policy.mode.as_plan_str(),
                before_tools
            );
            let after_json = format!(
                "{{\n  \"mode\": \"{}\",\n  \"defaultModel\": \"{model_name}\",\n  \"zenpieTools\": {:?}\n}}\n",
                agent.policy.mode.as_plan_str(),
                after_tools
            );
            changes.push(FileChange {
                path: config_path,
                real: real_path,
                before: Some(before_json),
                after: Some(after_json),
            });

            // 针对待写入或待移除的 Skills 补充独立文件 Diff
            let skills_root = agent
                .private_state
                .skills_dir
                .clone()
                .unwrap_or_else(|| format!("~/.{}/skills", agent.agent_id));
            for change in &pending_for_agent {
                if change.capability != Capability::Skills {
                    continue;
                }
                let skill_path = format!("{skills_root}/{}/SKILL.md", change.tool_id);
                let skill_real = PathBuf::from(skill_path.replace('~', "/Users/demo"));
                match change.kind {
                    PendingChangeKind::Write => changes.push(FileChange {
                        path: skill_path,
                        real: skill_real,
                        before: None,
                        after: Some(format!(
                            "---\nname: {}\n---\n\nManaged by ZenPie.\n",
                            change.tool_id
                        )),
                    }),
                    PendingChangeKind::Remove => changes.push(FileChange {
                        path: skill_path,
                        real: skill_real,
                        before: Some(format!(
                            "---\nname: {}\n---\n\nManaged by ZenPie.\n",
                            change.tool_id
                        )),
                        after: None,
                    }),
                }
            }
        }

        Preview {
            agent: agent.plugin_id.clone(),
            digest: format!(
                "demo-preview-{}-{}-{}",
                agent.agent_id,
                if is_unsync { "unsync" } else { "sync" },
                self.demo_snapshot_seq
            ),
            changes,
        }
    }
}
