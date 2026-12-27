pub mod catalog;
pub mod paste;
pub mod skills_catalog;
pub mod tool_groups;

use std::collections::BTreeSet;

use zenpie_api::{MatrixCapability, MatrixRowDto, PeerHealth, PeerInfo, ReflectedToolInfo};
use zenpie_decl::{Assignment, LoadMode, Targets, assignments_of};
use zenpie_x::json::{Value, json};

use self::catalog::non_empty_or;
use self::tool_groups::plugin_tools_for;
use crate::client::AdminClient;
pub use tool_groups::{
    ActiveMcpCapability, DETACHED_PLUGIN_SUFFIX, PEER_PREFIX, REMOVED_PEER_SUFFIX, TOOL_PREFIX,
    active_mcp_capabilities, find_peer_service, friendly_tool_plugin_label, mcp_rows_with_servers,
    merge_tool_assignments, parse_peer_service_assignment_id, peer_display_name,
    peer_service_assignment_id, reflected_tool_plugin_id, reflected_tool_summary,
    strip_detached_plugin_suffix, strip_removed_peer_suffix, tool_plugin_id,
    unified_tool_assignment_id,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Capability {
    Mcp,
    Skills,
}

impl Capability {
    pub fn slot(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Skills => "skills",
        }
    }
    pub fn page_title(self) -> &'static str {
        match self {
            Self::Mcp => "MCPs",
            Self::Skills => "技能库",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatrixRow {
    pub capability: Capability,
    pub plugin_id: String,
    pub assignment: Assignment,
}

#[derive(Debug)]
#[non_exhaustive]
pub enum MatrixError {
    Api(String),
}

impl std::fmt::Display for MatrixError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Api(v) => write!(f, "服务请求失败：{v}"),
        }
    }
}

impl std::error::Error for MatrixError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MatrixFilter {
    #[default]
    All,
    Unhealthy,
    Unassigned,
}

impl MatrixFilter {
    pub const ALL: [Self; 3] = [Self::All, Self::Unhealthy, Self::Unassigned];
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Unhealthy => "连接异常",
            Self::Unassigned => "未分配工具",
        }
    }
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Unhealthy => "unhealthy",
            Self::Unassigned => "unassigned",
        }
    }
}

pub fn default_assignment(id: &str, label: &str) -> Assignment {
    Assignment {
        id: id.into(),
        label: label.into(),
        enabled: true,
        targets: Targets::Global,
        load_mode: LoadMode::Static,
    }
}

pub fn unassigned(id: &str, label: &str) -> Assignment {
    Assignment {
        enabled: !(id.starts_with(TOOL_PREFIX) || id.starts_with(PEER_PREFIX)),
        ..default_assignment(id, label)
    }
}

pub(super) fn assignment_for_entry(
    assigned: &[Assignment],
    id: &str,
    fallback_label: &str,
    missing: fn(&str, &str) -> Assignment,
) -> Assignment {
    match assigned.iter().find(|a| a.id == id) {
        Some(a) if a.label.trim().is_empty() => Assignment {
            label: fallback_label.into(),
            ..a.clone()
        },
        Some(a) => a.clone(),
        None => missing(id, fallback_label),
    }
}

fn norm_agents(agents: &[String]) -> BTreeSet<String> {
    agents
        .iter()
        .map(|a| canonical_agent_id(a))
        .filter(|a| !a.is_empty())
        .collect()
}

pub fn canonical_agent_id(raw: &str) -> String {
    let t = raw.trim();
    t.strip_prefix("agent-").unwrap_or(t).to_ascii_lowercase()
}

pub fn is_agent_enabled_on_assignment(assignment: &Assignment, agent_id: &str) -> bool {
    let needle = canonical_agent_id(agent_id);
    assignment.enabled
        && !needle.is_empty()
        && match &assignment.targets {
            Targets::Global => true,
            Targets::Specific { agents } => agents.iter().any(|a| canonical_agent_id(a) == needle),
            _ => false,
        }
}

pub fn assignment_is_unassigned(assignment: &Assignment, known_agents: &[String]) -> bool {
    if !assignment.enabled {
        return true;
    }
    match &assignment.targets {
        Targets::Global => false,
        Targets::Specific { agents } => {
            agents.is_empty()
                || (!known_agents.is_empty()
                    && !known_agents
                        .iter()
                        .any(|c| is_agent_enabled_on_assignment(assignment, c)))
        }
        _ => true,
    }
}

pub fn toggle_agent_on_assignment(
    assignment: &Assignment,
    agent_id: &str,
    column_agents: &[String],
) -> Assignment {
    let norm = canonical_agent_id(agent_id);
    if norm.is_empty() {
        return assignment.clone();
    }
    set_agent_on_assignment(
        assignment,
        &norm,
        column_agents,
        !is_agent_enabled_on_assignment(assignment, &norm),
    )
}

pub fn set_agent_on_assignment(
    assignment: &Assignment,
    agent_id: &str,
    column_agents: &[String],
    enable_cell: bool,
) -> Assignment {
    let target = canonical_agent_id(agent_id);
    if target.is_empty() {
        return assignment.clone();
    }
    let mut next = assignment.clone();
    if !next.enabled {
        if enable_cell {
            next.enabled = true;
            next.targets = Targets::Specific {
                agents: vec![target],
            };
        }
        return next;
    }
    let mut set = match &next.targets {
        Targets::Global => norm_agents(column_agents),
        Targets::Specific { agents } => norm_agents(agents),
        _ => BTreeSet::new(),
    };
    if !column_agents.is_empty() {
        let valid = norm_agents(column_agents);
        set.retain(|id| valid.contains(id));
    }
    if enable_cell {
        set.insert(target);
    } else {
        set.remove(&target);
    }
    next.targets = Targets::Specific {
        agents: set.into_iter().collect(),
    };
    next
}

pub fn apply_column_bulk_toggle(
    rows: &[MatrixRow],
    agent_id: &str,
    column_agents: &[String],
    enable_cell: bool,
) -> Vec<MatrixRow> {
    rows.iter()
        .filter_map(|row| {
            let updated =
                set_agent_on_assignment(&row.assignment, agent_id, column_agents, enable_cell);
            (updated != row.assignment).then(|| MatrixRow {
                assignment: updated,
                ..row.clone()
            })
        })
        .collect()
}

fn build_mcp_extra_rows(
    plugin_id: &str,
    server_ids: &BTreeSet<&str>,
    assigned: &[Assignment],
    peers: &[PeerInfo],
    reflected: &[ReflectedToolInfo],
) -> Vec<MatrixRow> {
    let mk = |assignment: Assignment| MatrixRow {
        capability: Capability::Mcp,
        plugin_id: plugin_id.into(),
        assignment,
    };
    let mut out = Vec::new();
    let mut order: Vec<&str> = Vec::new();
    for pid in reflected
        .iter()
        .map(reflected_tool_plugin_id)
        .filter(|p| !p.is_empty())
    {
        if !order.contains(&pid) {
            order.push(pid);
        }
    }
    for t_pid in &order {
        let tools = plugin_tools_for(reflected, t_pid);
        let pname = tools
            .iter()
            .map(|t| t.plugin_name.trim())
            .find(|s| !s.is_empty())
            .unwrap_or("");
        let label = friendly_tool_plugin_label(t_pid, pname, &tools);
        let cid = unified_tool_assignment_id(t_pid);
        let matching: Vec<&Assignment> = assigned
            .iter()
            .filter(|a| {
                tool_plugin_id(&a.id) == Some(*t_pid)
                    || (!server_ids.contains(a.id.as_str()) && tools.iter().any(|t| t.name == a.id))
            })
            .collect();
        let prefer = tools.len() > 1 || matching.iter().any(|a| a.id.contains("::"));
        out.push(mk(merge_tool_assignments(&cid, &label, &matching, prefer)));
    }
    let mut detached: Vec<&str> = Vec::new();
    for t_pid in assigned
        .iter()
        .filter_map(|a| tool_plugin_id(&a.id))
        .filter(|p| !order.contains(p))
    {
        if !detached.contains(&t_pid) {
            detached.push(t_pid);
        }
    }
    for t_pid in detached {
        let matching: Vec<&Assignment> = assigned
            .iter()
            .filter(|a| tool_plugin_id(&a.id) == Some(t_pid))
            .collect();
        let cid = if matching.len() == 1 {
            matching[0].id.clone()
        } else {
            unified_tool_assignment_id(t_pid)
        };
        let raw_name = matching
            .iter()
            .map(|a| strip_detached_plugin_suffix(&a.label))
            .find(|s| !s.is_empty())
            .unwrap_or(t_pid);
        let mut merged = merge_tool_assignments(
            &cid,
            &format!(
                "{}{DETACHED_PLUGIN_SUFFIX}",
                friendly_tool_plugin_label(t_pid, raw_name, &[])
            ),
            &matching,
            true,
        );
        if !merged.label.ends_with(DETACHED_PLUGIN_SUFFIX) {
            merged.label = format!("{}{DETACHED_PLUGIN_SUFFIX}", merged.label.trim());
        }
        out.push(mk(merged));
    }
    let mut seen_peer = BTreeSet::new();
    for peer in peers.iter().filter(|p| p.enabled) {
        let legacy = assigned
            .iter()
            .find(|a| a.id == format!("{PEER_PREFIX}{}", peer.id) && a.enabled);
        for svc in &peer.mcp_services {
            let sid = svc.id.trim();
            if sid.is_empty() {
                continue;
            }
            let row_id = peer_service_assignment_id(&peer.id, sid);
            if !seen_peer.insert(row_id.clone()) {
                continue;
            }
            let lbl = non_empty_or(&svc.label, sid);
            let a = match assigned.iter().find(|a| a.id == row_id) {
                Some(x) => Assignment {
                    label: non_empty_or(strip_removed_peer_suffix(&x.label), lbl).into(),
                    ..x.clone()
                },
                None => match legacy {
                    None => unassigned(&row_id, lbl),
                    Some(l) => Assignment {
                        id: row_id,
                        label: lbl.into(),
                        enabled: l.enabled,
                        targets: l.targets.clone(),
                        load_mode: l.load_mode,
                    },
                },
            };
            out.push(mk(a));
        }
    }
    for a in assigned {
        let Some((pid, sid)) = parse_peer_service_assignment_id(&a.id) else {
            continue;
        };
        if !seen_peer.insert(a.id.clone()) {
            continue;
        }
        let base = non_empty_or(strip_removed_peer_suffix(&a.label), sid);
        let pending = peers.iter().any(|p| {
            p.id == pid
                && p.enabled
                && matches!(p.health, PeerHealth::Probing | PeerHealth::Unreachable)
        });
        out.push(mk(Assignment {
            label: if pending {
                base.into()
            } else {
                format!("{base}{REMOVED_PEER_SUFFIX}")
            },
            ..a.clone()
        }));
    }
    out
}

pub fn rows_with_peers_and_tools(
    capability: Capability,
    plugin_id: &str,
    settings: &Value,
    peers: &[PeerInfo],
    reflected_tools: &[ReflectedToolInfo],
) -> Vec<MatrixRow> {
    let (list, label_key) = match capability {
        Capability::Mcp => ("servers", "label"),
        Capability::Skills => ("skills", "name"),
    };
    let entries: Vec<(&str, &str)> = settings
        .get(list)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let id = e.get("id")?.as_str()?;
            Some((id, e.get(label_key).and_then(Value::as_str).unwrap_or(id)))
        })
        .collect();
    let assigned = assignments_of(settings);
    let mut rows: Vec<MatrixRow> = entries
        .iter()
        .map(|&(id, lbl)| MatrixRow {
            capability,
            plugin_id: plugin_id.into(),
            assignment: assignment_for_entry(&assigned, id, lbl, unassigned),
        })
        .collect();
    if capability == Capability::Mcp {
        let sids: BTreeSet<&str> = entries.iter().map(|&(id, _)| id).collect();
        rows.extend(build_mcp_extra_rows(
            plugin_id,
            &sids,
            &assigned,
            peers,
            reflected_tools,
        ));
    }
    rows
}

fn api_err<E: std::fmt::Display>(e: E) -> MatrixError {
    MatrixError::Api(e.to_string())
}

#[derive(Debug, Clone)]
pub struct Matrix {
    admin: AdminClient,
}

impl Matrix {
    pub fn new(admin: AdminClient) -> Self {
        Self { admin }
    }

    fn to_api_cap(c: Capability) -> MatrixCapability {
        match c {
            Capability::Mcp => MatrixCapability::Mcp,
            Capability::Skills => MatrixCapability::Skills,
        }
    }

    fn from_api_cap(c: MatrixCapability) -> Capability {
        match c {
            MatrixCapability::Mcp => Capability::Mcp,
            MatrixCapability::Skills => Capability::Skills,
        }
    }

    pub async fn rows_and_reflected_tools(
        &self,
    ) -> Result<(Vec<MatrixRow>, Vec<ReflectedToolInfo>), MatrixError> {
        let snap = self.admin.matrix_snapshot().await.map_err(api_err)?;
        crate::skill_meta::sync_from_api_map(snap.skill_meta);
        let rows = snap
            .rows
            .into_iter()
            .map(|r| MatrixRow {
                capability: Self::from_api_cap(r.capability),
                plugin_id: r.plugin_id,
                assignment: r.assignment,
            })
            .collect();
        Ok((rows, snap.reflected_tools))
    }

    pub async fn remove(&self, c: Capability, entry_id: &str) -> Result<Value, MatrixError> {
        self.admin
            .delete_matrix_entry(Self::to_api_cap(c), entry_id)
            .await
            .map_err(api_err)
    }

    pub async fn set(&self, row: &MatrixRow) -> Result<Value, MatrixError> {
        self.set_batch(std::slice::from_ref(row)).await
    }

    pub async fn set_batch(&self, rows: &[MatrixRow]) -> Result<Value, MatrixError> {
        let dtos: Vec<MatrixRowDto> = rows
            .iter()
            .map(|r| MatrixRowDto {
                capability: Self::to_api_cap(r.capability),
                plugin_id: r.plugin_id.clone(),
                assignment: r.assignment.clone(),
            })
            .collect();
        let saved = self.admin.save_matrix_batch(dtos).await.map_err(api_err)?;
        Ok(json!({ "rows": saved }))
    }
}
