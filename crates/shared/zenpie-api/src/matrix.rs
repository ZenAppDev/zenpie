use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use zenpie_decl::{Assignment, LoadMode, Targets};

use crate::{FederationMcpService, PeerInfo, ReflectedToolInfo};

pub const PEER_PREFIX: &str = "peer:";
pub const TOOL_PREFIX: &str = "tool:";
pub const DETACHED_PLUGIN_SUFFIX: &str = "（插件未启用）";
pub const REMOVED_PEER_SUFFIX: &str = "（已移除）";

fn strip_suffix_rep<'a>(label: &'a str, suffix: &str) -> &'a str {
    let mut s = label.trim();
    while let Some(r) = s.strip_suffix(suffix) {
        s = r.trim();
    }
    s
}

pub fn strip_removed_peer_suffix(label: &str) -> &str {
    strip_suffix_rep(label, REMOVED_PEER_SUFFIX)
}

pub fn strip_detached_plugin_suffix(label: &str) -> &str {
    strip_suffix_rep(label, DETACHED_PLUGIN_SUFFIX)
}

pub fn canonical_matrix_agent_id(raw: &str) -> String {
    let t = raw.trim();
    t.strip_prefix("agent-").unwrap_or(t).to_ascii_lowercase()
}

pub fn is_agent_enabled_on_assignment(assignment: &Assignment, agent_id: &str) -> bool {
    let needle = canonical_matrix_agent_id(agent_id);
    assignment.enabled
        && !needle.is_empty()
        && match &assignment.targets {
            Targets::Global => true,
            Targets::Specific { agents } => agents
                .iter()
                .any(|a| canonical_matrix_agent_id(a) == needle),
            _ => false,
        }
}

pub fn parse_peer_service_assignment_id(id: &str) -> Option<(&str, &str)> {
    let (p, s) = id.trim().strip_prefix(PEER_PREFIX)?.split_once('/')?;
    let (p, s) = (p.trim(), s.trim());
    (!p.is_empty() && !s.is_empty()).then_some((p, s))
}

pub fn peer_service_assignment_id(peer_id: &str, service_id: &str) -> String {
    format!("{PEER_PREFIX}{}/{}", peer_id.trim(), service_id.trim())
}

pub fn tool_plugin_id(assignment_id: &str) -> Option<&str> {
    assignment_id
        .trim()
        .strip_prefix(TOOL_PREFIX)?
        .split("::")
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub fn unified_tool_assignment_id(plugin_id: &str) -> String {
    format!("{TOOL_PREFIX}{}", plugin_id.trim())
}

pub fn reflected_tool_plugin_id(tool: &ReflectedToolInfo) -> &str {
    let t = tool.plugin_id.trim();
    if t.is_empty() {
        tool_plugin_id(&tool.tool_id).unwrap_or_default()
    } else {
        t
    }
}

pub fn find_peer_service<'a>(
    peers: &'a [PeerInfo],
    peer_id: &str,
    service_id: &str,
) -> Option<(&'a PeerInfo, &'a FederationMcpService)> {
    let p = peers.iter().find(|p| p.id == peer_id && p.enabled)?;
    Some((p, p.mcp_services.iter().find(|s| s.id == service_id)?))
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

pub fn unassigned_assignment(id: &str, label: &str) -> Assignment {
    Assignment {
        enabled: !(id.starts_with(TOOL_PREFIX) || id.starts_with(PEER_PREFIX)),
        ..default_assignment(id, label)
    }
}

pub fn assignment_for_entry(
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

pub fn friendly_tool_plugin_label(
    plugin_id: &str,
    plugin_name: &str,
    tools: &[&ReflectedToolInfo],
) -> String {
    let cleaned = strip_detached_plugin_suffix(plugin_name);
    if !cleaned.is_empty() && cleaned != plugin_id {
        return cleaned.into();
    }
    if let Some(cat) = tools.iter().find_map(|t| {
        t.category_label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }) {
        return cat.into();
    }
    if let Some(pn) = tools.iter().find_map(|t| {
        let s = strip_detached_plugin_suffix(&t.plugin_name);
        (!s.is_empty() && s != plugin_id).then_some(s)
    }) {
        return pn.into();
    }
    if let [single] = tools {
        let title = single.title.as_deref().map(str::trim).unwrap_or("");
        if !title.is_empty() {
            return title.into();
        }
        let name = single.name.trim();
        if !name.is_empty() {
            return name.into();
        }
    }
    plugin_id.strip_prefix("tools-").unwrap_or(plugin_id).into()
}

pub fn merge_tool_assignments(
    canonical_id: &str,
    default_label: &str,
    candidates: &[&Assignment],
    prefer_unified_label: bool,
) -> Assignment {
    if candidates.is_empty() {
        return unassigned_assignment(canonical_id, default_label);
    }
    let prefix = format!("{canonical_id}::");
    let per_tool: Vec<&Assignment> = candidates
        .iter()
        .copied()
        .filter(|a| a.id.starts_with(&prefix))
        .collect();
    let exact = candidates.iter().copied().find(|a| a.id == canonical_id);
    if per_tool.is_empty()
        && let Some(e) = exact
    {
        let cleaned = strip_detached_plugin_suffix(&e.label);
        let label = if cleaned.is_empty() || prefer_unified_label {
            default_label
        } else {
            cleaned
        };
        return Assignment {
            id: canonical_id.into(),
            label: label.into(),
            ..e.clone()
        };
    }
    let pool = if per_tool.is_empty() {
        candidates.to_vec()
    } else {
        per_tool
    };
    let enabled = pool.iter().any(|a| a.enabled);
    let active: Vec<&Assignment> = if enabled {
        pool.into_iter().filter(|a| a.enabled).collect()
    } else {
        pool
    };
    let targets = if active.iter().any(|a| matches!(a.targets, Targets::Global)) {
        Targets::Global
    } else {
        let mut union = BTreeSet::new();
        for a in &active {
            if let Targets::Specific { agents } = &a.targets {
                union.extend(
                    agents
                        .iter()
                        .map(|x| canonical_matrix_agent_id(x))
                        .filter(|x| !x.is_empty()),
                );
            }
        }
        Targets::Specific {
            agents: union.into_iter().collect(),
        }
    };
    let load_mode = if active.iter().any(|a| a.load_mode == LoadMode::Dynamic) {
        LoadMode::Dynamic
    } else {
        LoadMode::Static
    };
    let label = if prefer_unified_label {
        default_label.into()
    } else {
        exact
            .into_iter()
            .chain(active)
            .map(|a| strip_detached_plugin_suffix(&a.label))
            .find(|s| !s.is_empty())
            .unwrap_or(default_label)
            .into()
    };
    Assignment {
        id: canonical_id.into(),
        label,
        enabled,
        targets,
        load_mode,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatrixCapability {
    Mcp,
    Skills,
}

impl MatrixCapability {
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

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "mcp" => Some(Self::Mcp),
            "skills" => Some(Self::Skills),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MatrixRowDto {
    pub capability: MatrixCapability,
    pub plugin_id: String,
    pub assignment: Assignment,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct CapabilityPluginDto {
    pub id: String,
    pub name: String,
    pub slot: String,
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SkillOriginKind {
    Remote {
        source_label: Option<String>,
        repository: String,
        commit_sha: String,
    },
    #[default]
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct SkillOriginMeta {
    pub origin: SkillOriginKind,
    pub display_path: String,
    pub summary: String,
}

impl SkillOriginMeta {
    pub fn is_remote(&self) -> bool {
        matches!(self.origin, SkillOriginKind::Remote { .. })
    }

    pub fn source_chip_label(&self) -> &str {
        match &self.origin {
            SkillOriginKind::Remote {
                source_label: Some(label),
                ..
            } if !label.trim().is_empty() => label.trim(),
            SkillOriginKind::Remote { .. } => "Git 锁定",
            SkillOriginKind::Local => "本地",
        }
    }

    pub fn commit_short(&self) -> Option<String> {
        match &self.origin {
            SkillOriginKind::Remote { commit_sha, .. } if !commit_sha.is_empty() => {
                Some(commit_sha.chars().take(7).collect())
            }
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct MatrixSnapshotDto {
    pub capabilities: Vec<CapabilityPluginDto>,
    pub rows: Vec<MatrixRowDto>,
    pub agents: Vec<String>,
    pub reflected_tools: Vec<ReflectedToolInfo>,
    pub skill_meta: BTreeMap<String, SkillOriginMeta>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SaveMatrixBatchRequest {
    pub rows: Vec<MatrixRowDto>,
}
