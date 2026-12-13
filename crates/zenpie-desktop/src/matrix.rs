//! 能力分配二维矩阵控制器与纯函数模型（02-layout.md，E2E-DESKTOP-002）。
//!
//! 每个条目包含三个控制维度：是否启用（`enabled`）× 分配给哪些 AI 工具（`targets`）× 常驻或按需加载（`load_mode`），
//! 统一保存在核心组件模块设置里的 `assignments`（`zenpie_decl::Assignment`）。
//!
//! - MCP（含所有活跃 `Slot::Tools` 插件动态反射出的整插件能力 `tool:<plugin_id>`，兼容旧版 `tool:<plugin_id>::<name>`）
//!   在本地服务或当前服务器运行：经管理接口写入插件设置后广播 `plugin.settings_changed`；
//! - 远程服务器导出的 MCP 工具（06-multi-instance-federation.md）按服务器生成 `peer:<peer_id>` 行，
//!   未分配时默认不加载（06-multi-instance-federation.md：新增远程服务器不会自动扩大任何 AI 工具的可见范围）；
//! - 技能库在本机运行：写入内嵌 `zenpie-agent` 的插件设置并持久化落盘，下次 `list-index` 即刻生效。

pub mod catalog;
pub mod paste;
pub mod skills_catalog;
pub mod tool_groups;

pub use tool_groups::{
    ActiveMcpCapability, DETACHED_PLUGIN_SUFFIX, PEER_PREFIX, REMOVED_PEER_SUFFIX, TOOL_PREFIX,
    active_mcp_capabilities, build_tool_groups_normalize_call, friendly_tool_plugin_label,
    merge_tool_assignments, parse_tool_groups_normalize_response, reflected_tool_plugin_id,
    reflected_tool_summary, strip_detached_plugin_suffix, tool_plugin_id,
    unified_tool_assignment_id,
};

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::client::AdminClient;
use serde_json::{Value, json};
use thiserror::Error;
use zenpie_agent::LocalHost;
use zenpie_api::{ReflectedToolInfo, RemoteSkillsResponse};
use zenpie_decl::{Assignment, LoadMode, Targets, assignments_of};

/// 设置模块名。
pub const MODULE: &str = "default";

/// 矩阵的一类能力。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Capability {
    /// MCP 服务与动态反射的 `Slot::Tools` 工具插件（`mcp` 核心组件槽位）。
    Mcp,
    /// 技能库（本机 `skills` 核心组件槽位）。
    Skills,
}

impl Capability {
    /// 槽位名。
    pub fn slot(self) -> &'static str {
        match self {
            Capability::Mcp => "mcp",
            Capability::Skills => "skills",
        }
    }

    /// 页面主标题。
    pub fn page_title(self) -> &'static str {
        match self {
            Capability::Mcp => "MCPs",
            Capability::Skills => "技能库",
        }
    }
}

/// 矩阵的一行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MatrixRow {
    /// 能力类别。
    pub capability: Capability,
    /// 承载该能力的核心组件插件 ID。
    pub plugin_id: String,
    /// 当前分配（未配置时默认「全部 AI 工具、常驻加载」）。
    pub assignment: Assignment,
}

/// 矩阵操作失败。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum MatrixError {
    /// 该能力尚未启用核心组件。
    #[error("尚未启用 {0} 核心组件")]
    NoHub(&'static str),
    /// 条目不存在。
    #[error("条目 {0} 不存在")]
    UnknownEntry(String),
    /// 服务请求失败。
    #[error("服务请求失败：{0}")]
    Api(String),
    /// 本机插件运行异常。
    #[error("本机插件运行异常：{0}")]
    Local(String),
}

/// 「已添加与分配」二维矩阵顶部筛选条件。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MatrixFilter {
    /// 全部条目。
    #[default]
    All,
    /// 连接异常、缺少必填密钥、同步报错或已移除的远程服务器。
    Unhealthy,
    /// 已停用或未勾选任何 AI 工具。
    Unassigned,
}

impl MatrixFilter {
    /// 固定顺序的全部筛选项。
    pub const ALL: [Self; 3] = [Self::All, Self::Unhealthy, Self::Unassigned];

    /// 平实中文标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Unhealthy => "连接异常",
            Self::Unassigned => "未分配工具",
        }
    }

    /// 稳定键值。
    pub const fn as_key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Unhealthy => "unhealthy",
            Self::Unassigned => "unassigned",
        }
    }
}

pub(crate) fn default_assignment(id: &str, label: &str) -> Assignment {
    Assignment {
        id: id.to_string(),
        label: label.to_string(),
        enabled: true,
        targets: Targets::Global,
        load_mode: LoadMode::Static,
    }
}

/// 未分配时的默认值：外部 MCP 服务与技能为「全部 AI 工具、常驻加载」；
/// 动态反射的 `Slot::Tools` 工具（`tool:*`）与远程服务器工具（`peer:*`，06-multi-instance-federation.md）默认关闭，需在矩阵中显式开启。
pub(crate) fn unassigned(id: &str, label: &str) -> Assignment {
    if id.starts_with(TOOL_PREFIX) || id.starts_with(PEER_PREFIX) {
        Assignment {
            enabled: false,
            ..default_assignment(id, label)
        }
    } else {
        default_assignment(id, label)
    }
}

/// 规范化 AI 工具标识（去掉可选 `agent-` 前缀并转小写）。
pub fn canonical_agent_id(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("agent-")
        .unwrap_or(trimmed)
        .to_ascii_lowercase()
}

/// 判断单条分配对指定 `agent_id` 是否处于启用可见状态。
pub fn is_agent_enabled_on_assignment(assignment: &Assignment, agent_id: &str) -> bool {
    if !assignment.enabled {
        return false;
    }
    let needle = canonical_agent_id(agent_id);
    if needle.is_empty() {
        return false;
    }
    match &assignment.targets {
        Targets::Global => true,
        Targets::Specific { agents } => agents.iter().any(|a| canonical_agent_id(a) == needle),
        _ => false,
    }
}

/// 判断单条分配是否处于「未分配工具」状态（已停用，或指定模式下未命中任何已知 AI 工具）。
pub fn assignment_is_unassigned(assignment: &Assignment, known_agents: &[String]) -> bool {
    if !assignment.enabled {
        return true;
    }
    match &assignment.targets {
        Targets::Global => false,
        Targets::Specific { agents } => {
            if agents.is_empty() {
                return true;
            }
            if known_agents.is_empty() {
                return false;
            }
            !known_agents
                .iter()
                .any(|col| is_agent_enabled_on_assignment(assignment, col))
        }
        _ => true,
    }
}

/// 在二维矩阵单元格中切换单个 AI 工具的开关状态，返回新的 [`Assignment`]。
///
/// - 若条目原先为停用（`!enabled`）且用户点击某个 AI 工具开启：自动启用该条目并仅勾选该工具；
/// - 若条目原先为 `Targets::Global` 且用户点击取消某个 AI 工具：自动转为 `Targets::Specific`，保留其余全部列工具；
/// - 若 `Targets::Specific` 勾选齐了当前全部已检测 AI 工具列（且无额外旧工具）：保持显式列表或按需完整保留。
pub fn toggle_agent_on_assignment(
    assignment: &Assignment,
    agent_id: &str,
    column_agents: &[String],
) -> Assignment {
    let target_norm = canonical_agent_id(agent_id);
    if target_norm.is_empty() {
        return assignment.clone();
    }
    let currently_on = is_agent_enabled_on_assignment(assignment, &target_norm);
    set_agent_on_assignment(assignment, &target_norm, column_agents, !currently_on)
}

/// 显式将单条分配在 `agent_id` 列上设为开启或关闭。
pub fn set_agent_on_assignment(
    assignment: &Assignment,
    agent_id: &str,
    column_agents: &[String],
    enable_cell: bool,
) -> Assignment {
    let target_norm = canonical_agent_id(agent_id);
    if target_norm.is_empty() {
        return assignment.clone();
    }
    let mut next = assignment.clone();
    if !next.enabled {
        if !enable_cell {
            return next;
        }
        next.enabled = true;
        next.targets = Targets::Specific {
            agents: vec![target_norm],
        };
        return next;
    }

    let mut set: BTreeSet<String> = match &next.targets {
        Targets::Global => column_agents
            .iter()
            .map(|a| canonical_agent_id(a))
            .filter(|a| !a.is_empty())
            .collect(),
        Targets::Specific { agents } => agents
            .iter()
            .map(|a| canonical_agent_id(a))
            .filter(|a| !a.is_empty())
            .collect(),
        _ => BTreeSet::new(),
    };

    if enable_cell {
        set.insert(target_norm);
    } else {
        set.remove(&target_norm);
    }

    next.targets = Targets::Specific {
        agents: set.into_iter().collect(),
    };
    next
}

/// 统计当前可见行中在 `agent_id` 列处于启用状态的行数。
pub fn column_enabled_count(rows: &[&MatrixRow], agent_id: &str) -> usize {
    rows.iter()
        .filter(|r| is_agent_enabled_on_assignment(&r.assignment, agent_id))
        .count()
}

/// 针对当前筛选结果执行整列「全部开启 / 全部关闭」，返回发生变化的待保存行批次。
pub fn apply_column_bulk_toggle(
    rows: &[MatrixRow],
    agent_id: &str,
    column_agents: &[String],
    enable_cell: bool,
) -> Vec<MatrixRow> {
    let mut changed = Vec::new();
    for row in rows {
        let updated =
            set_agent_on_assignment(&row.assignment, agent_id, column_agents, enable_cell);
        if updated != row.assignment {
            let mut next_row = row.clone();
            next_row.assignment = updated;
            changed.push(next_row);
        }
    }
    changed
}

/// 从插件设置里列出条目（纯函数）：MCP 取 `servers`，技能库取 `skills`。
pub fn rows_of(capability: Capability, plugin_id: &str, settings: &Value) -> Vec<MatrixRow> {
    rows_with_peers_and_tools(capability, plugin_id, settings, &[], &[])
}

/// 同 [`rows_of`]，MCP 再附加已关联远程服务器各一行（`peer:<peer_id>`，展示名 `远程服务器 · <名称>`）。
///
/// `peers` 为 `(peer_id, 展示名)`；已有分配记录但服务器已移除的 `peer:*` 行也保留，便于用户查看并清理。
pub fn rows_with_peers(
    capability: Capability,
    plugin_id: &str,
    settings: &Value,
    peers: &[(String, String)],
) -> Vec<MatrixRow> {
    rows_with_peers_and_tools(capability, plugin_id, settings, peers, &[])
}

/// 同 [`rows_with_peers`]，MCP 再按网关 `/api/v1/mcp/tools` 动态反射全部活跃 `Slot::Tools` 插件工具。
///
/// 同一工具插件合并生成单一 `tool:<plugin_id>` 行（未分配时默认关闭，兼容读取旧版 `tool:<plugin_id>::<name>` 与裸工具名）；
/// 已有分配记录但对应工具插件已停用/卸载的 `tool:*` 行也会保留并标记「插件未启用」，便于查看与清理。
pub fn rows_with_peers_and_tools(
    capability: Capability,
    plugin_id: &str,
    settings: &Value,
    peers: &[(String, String)],
    reflected_tools: &[ReflectedToolInfo],
) -> Vec<MatrixRow> {
    let (list, label_key) = match capability {
        Capability::Mcp => ("servers", "label"),
        Capability::Skills => ("skills", "name"),
    };
    let entries: Vec<(String, String)> = settings
        .get(list)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| {
            let id = e.get("id")?.as_str()?.to_string();
            let label = e
                .get(label_key)
                .and_then(Value::as_str)
                .unwrap_or(&id)
                .to_string();
            Some((id, label))
        })
        .collect();
    let assigned = assignments_of(settings);
    if capability == Capability::Mcp {
        let server_ids: BTreeSet<&str> = entries.iter().map(|(id, _)| id.as_str()).collect();
        let mut plugin_order: Vec<String> = Vec::new();
        for tool in reflected_tools {
            let pid = reflected_tool_plugin_id(tool);
            if !pid.is_empty() && !plugin_order.iter().any(|existing| existing == pid) {
                plugin_order.push(pid.to_string());
            }
        }

        let mut unified_tool_rows: Vec<MatrixRow> = Vec::new();
        for t_pid in &plugin_order {
            let plugin_tools: Vec<&ReflectedToolInfo> = reflected_tools
                .iter()
                .filter(|t| reflected_tool_plugin_id(t) == t_pid)
                .collect();
            let plugin_name = plugin_tools
                .iter()
                .find_map(|t| (!t.plugin_name.trim().is_empty()).then_some(t.plugin_name.trim()))
                .unwrap_or("");
            let display_label = friendly_tool_plugin_label(t_pid, plugin_name, &plugin_tools);
            let canonical_id = unified_tool_assignment_id(t_pid);
            let matching: Vec<&Assignment> = assigned
                .iter()
                .filter(|a| {
                    tool_plugin_id(&a.id) == Some(t_pid.as_str())
                        || (!server_ids.contains(a.id.as_str())
                            && plugin_tools.iter().any(|t| t.name == a.id))
                })
                .collect();
            let merged = merge_tool_assignments(
                &canonical_id,
                &display_label,
                &matching,
                plugin_tools.len() > 1 || matching.iter().any(|a| a.id.contains("::")),
            );
            unified_tool_rows.push(MatrixRow {
                capability,
                plugin_id: plugin_id.to_string(),
                assignment: merged,
            });
        }

        // Preserve detached tool:* assignments when a tool plugin is disabled or uninstalled,
        // grouping multiple tools from the same inactive plugin into a single row.
        let mut detached_plugins: Vec<String> = Vec::new();
        for a in &assigned {
            if let Some(t_pid) = tool_plugin_id(&a.id)
                && !plugin_order.iter().any(|active| active == t_pid)
                && !detached_plugins.iter().any(|seen| seen == t_pid)
            {
                detached_plugins.push(t_pid.to_string());
            }
        }
        for t_pid in detached_plugins {
            let matching: Vec<&Assignment> = assigned
                .iter()
                .filter(|a| tool_plugin_id(&a.id) == Some(t_pid.as_str()))
                .collect();
            let canonical_id = if matching.len() == 1 {
                matching[0].id.clone()
            } else {
                unified_tool_assignment_id(&t_pid)
            };
            let base_label = friendly_tool_plugin_label(
                &t_pid,
                matching
                    .iter()
                    .find_map(|a| {
                        let lbl = strip_detached_plugin_suffix(&a.label);
                        (!lbl.is_empty() && !tool_groups::is_legacy_single_tool_label(lbl))
                            .then_some(lbl)
                    })
                    .unwrap_or(&t_pid),
                &[],
            );
            let detached_label = format!("{base_label}{DETACHED_PLUGIN_SUFFIX}");
            let mut merged =
                merge_tool_assignments(&canonical_id, &detached_label, &matching, true);
            if !merged.label.ends_with(DETACHED_PLUGIN_SUFFIX) {
                merged.label = format!("{}{DETACHED_PLUGIN_SUFFIX}", merged.label.trim());
            }
            unified_tool_rows.push(MatrixRow {
                capability,
                plugin_id: plugin_id.to_string(),
                assignment: merged,
            });
        }

        let mut peer_ids: Vec<(String, String)> = peers
            .iter()
            .map(|(id, name)| (format!("{PEER_PREFIX}{id}"), format!("远程服务器 · {name}")))
            .collect();
        for a in &assigned {
            if let Some(id) = a.id.strip_prefix(PEER_PREFIX)
                && !peer_ids.iter().any(|(pid, _)| pid == &a.id)
            {
                peer_ids.push((
                    a.id.clone(),
                    format!("远程服务器 · {id}{REMOVED_PEER_SUFFIX}"),
                ));
            }
        }

        let mut rows: Vec<MatrixRow> = entries
            .into_iter()
            .map(|(id, label)| MatrixRow {
                capability,
                plugin_id: plugin_id.to_string(),
                assignment: match assigned.iter().find(|a| a.id == id) {
                    Some(a) if a.label.is_empty() => Assignment {
                        label: label.clone(),
                        ..a.clone()
                    },
                    Some(a) => a.clone(),
                    None => unassigned(&id, &label),
                },
            })
            .collect();
        rows.extend(unified_tool_rows);
        rows.extend(peer_ids.into_iter().map(|(id, label)| MatrixRow {
            capability,
            plugin_id: plugin_id.to_string(),
            assignment: match assigned.iter().find(|a| a.id == id) {
                Some(a) if a.label.is_empty() => Assignment {
                    label: label.clone(),
                    ..a.clone()
                },
                Some(a) => a.clone(),
                None => unassigned(&id, &label),
            },
        }));
        return rows;
    }
    entries
        .into_iter()
        .map(|(id, label)| MatrixRow {
            capability,
            plugin_id: plugin_id.to_string(),
            assignment: match assigned.iter().find(|a| a.id == id) {
                Some(a) if a.label.is_empty() => Assignment {
                    label: label.clone(),
                    ..a.clone()
                },
                Some(a) => a.clone(),
                None => unassigned(&id, &label),
            },
        })
        .collect()
}

/// 移除指定的分配条目（纯函数，用于清理已停用/已卸载的 `tool:*` 或已移除的 `peer:*` 旧记录）。
///
/// 清理 `tool:<plugin_id>`（或 `tool:<plugin_id>::<tool>`）时同步移除同一插件下全部 `tool:<plugin_id>*`
/// 及对应的历史裸工具名条目，避免重新刷新时再次浮现残留行。
pub fn remove_assignment(settings: &Value, entry_id: &str) -> Value {
    remove_assignment_with_tools(settings, entry_id, &[], &[])
}

/// 结合当前反射工具集及插件返回的旧 ID 列表清理指定分配条目。
pub fn remove_assignment_with_tools(
    settings: &Value,
    entry_id: &str,
    reflected_tools: &[ReflectedToolInfo],
    extra_legacy_ids: &[String],
) -> Value {
    let mut out = if settings.is_object() {
        settings.clone()
    } else {
        json!({})
    };
    let target = entry_id.trim();
    if target.is_empty() {
        return out;
    }
    let server_ids: BTreeSet<String> = settings
        .get("servers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| e.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    let mut list = assignments_of(settings);
    if let Some(t_pid) = tool_plugin_id(target) {
        let bare_aliases = tool_groups::legacy_bare_names_for_plugin_tools(t_pid, reflected_tools);
        list.retain(|a| {
            a.id != target
                && tool_plugin_id(&a.id) != Some(t_pid)
                && !(bare_aliases.contains(&a.id) && !server_ids.contains(&a.id))
                && !(extra_legacy_ids.contains(&a.id) && !server_ids.contains(&a.id))
        });
    } else {
        list.retain(|a| a.id != target);
    }
    out["assignments"] = serde_json::to_value(list).unwrap_or(Value::Null);
    out
}

/// 写入（覆盖同 id）一条分配，其余设置字段原样保留（纯函数）。
pub fn upsert(settings: &Value, assignment: &Assignment) -> Value {
    upsert_with_tools(settings, assignment, &[], &[])
}

/// 写入一条分配，结合反射工具集与插件归并结果清理遗留单工具及裸工具名条目。
pub fn upsert_with_tools(
    settings: &Value,
    assignment: &Assignment,
    reflected_tools: &[ReflectedToolInfo],
    extra_legacy_ids: &[String],
) -> Value {
    let mut out = if settings.is_object() {
        settings.clone()
    } else {
        json!({})
    };
    let mut clean_assignment = assignment.clone();
    if tool_plugin_id(&clean_assignment.id).is_some() {
        clean_assignment.label = strip_detached_plugin_suffix(&clean_assignment.label).to_string();
    }
    let server_ids: BTreeSet<String> = settings
        .get("servers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| e.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    let mut list = assignments_of(settings);
    if let Some(t_pid) = tool_plugin_id(&clean_assignment.id)
        && clean_assignment.id == unified_tool_assignment_id(t_pid)
    {
        let per_tool_prefix = format!("{TOOL_PREFIX}{t_pid}::");
        let bare_aliases = tool_groups::legacy_bare_names_for_plugin_tools(t_pid, reflected_tools);
        list.retain(|a| {
            !a.id.starts_with(&per_tool_prefix)
                && !(bare_aliases.contains(&a.id) && !server_ids.contains(&a.id))
                && !(extra_legacy_ids.contains(&a.id) && !server_ids.contains(&a.id))
        });
    }
    match list.iter_mut().find(|a| a.id == clean_assignment.id) {
        Some(a) => *a = clean_assignment,
        None => list.push(clean_assignment),
    }
    out["assignments"] = serde_json::to_value(list).unwrap_or(Value::Null);
    out
}

/// 将远程网关返回的技能库摘要与分配列表合并为桌面端二维矩阵行。
pub fn rows_from_remote_skills(plugin_id: &str, resp: &RemoteSkillsResponse) -> Vec<MatrixRow> {
    resp.skills
        .iter()
        .map(|skill| {
            let fallback_name = if skill.name.trim().is_empty() {
                skill.id.as_str()
            } else {
                skill.name.as_str()
            };
            let assignment = match resp.assignments.iter().find(|a| a.id == skill.id) {
                Some(a) if a.label.is_empty() => Assignment {
                    label: fallback_name.to_string(),
                    ..a.clone()
                },
                Some(a) => a.clone(),
                None => default_assignment(&skill.id, fallback_name),
            };
            MatrixRow {
                capability: Capability::Skills,
                plugin_id: plugin_id.to_string(),
                assignment,
            }
        })
        .collect()
}

/// 将批量变更合并进远程技能分配列表，保留既有未修改条目顺序。
pub fn merge_remote_skill_assignments(
    current: &[Assignment],
    updates: &[Assignment],
) -> Vec<Assignment> {
    let mut next = current.to_vec();
    for item in updates {
        match next.iter_mut().find(|a| a.id == item.id) {
            Some(existing) => *existing = item.clone(),
            None => next.push(item.clone()),
        }
    }
    next
}

/// 矩阵控制器：管理接口（服务侧）+ 内嵌 `zenpie-agent`（本机侧）。
#[derive(Debug, Clone)]
pub struct Matrix {
    admin: AdminClient,
    agent: Option<Arc<LocalHost>>,
}

impl Matrix {
    /// `agent` 为 `None` 时只管理服务侧（远程无界面服务器不含本机插件）。
    pub fn new(admin: AdminClient, agent: Option<Arc<LocalHost>>) -> Self {
        Self { admin, agent }
    }

    async fn gateway_hub(&self, slot: &str) -> Result<Option<String>, MatrixError> {
        let plugins = self
            .admin
            .plugins()
            .await
            .map_err(|e| MatrixError::Api(e.to_string()))?;
        Ok(plugins
            .into_iter()
            .find(|p| {
                p.enabled
                    && matches!(p.state, zenpie_api::PluginState::Active { .. })
                    && p.slots.iter().any(|s| s.slot == slot)
            })
            .map(|p| p.id))
    }

    async fn hub(&self, c: Capability) -> Result<Option<String>, MatrixError> {
        match c {
            Capability::Skills => Ok(self.agent.as_ref().and_then(|a| a.skills_hub())),
            other => self.gateway_hub(other.slot()).await,
        }
    }

    async fn settings(&self, c: Capability, plugin: &str) -> Result<Value, MatrixError> {
        match (c, &self.agent) {
            (Capability::Skills, Some(a)) => Ok(a.settings(plugin, MODULE)),
            (Capability::Skills, None) => Err(MatrixError::NoHub("skills")),
            _ => self
                .admin
                .settings(plugin, MODULE)
                .await
                .map_err(|e| MatrixError::Api(e.to_string())),
        }
    }

    /// 服务已关联的远程服务器 `(peer_id, 展示名)`（读取失败时视为空，矩阵其余部分照常可用）。
    async fn peers(&self) -> Vec<(String, String)> {
        self.admin
            .peers()
            .await
            .unwrap_or_default()
            .into_iter()
            .map(|p| {
                let name = if p.name.is_empty() {
                    p.id.clone()
                } else {
                    p.name
                };
                (p.id, name)
            })
            .collect()
    }

    /// 网关当前活跃 `Slot::Tools` 插件动态反射出的工具列表（读取失败时视为空）。
    async fn reflected_tools(&self) -> Vec<ReflectedToolInfo> {
        self.admin
            .mcp_tools()
            .await
            .map(|r| r.tools)
            .unwrap_or_default()
    }

    async fn rows_for(&self, c: Capability, plugin: &str, settings: &Value) -> Vec<MatrixRow> {
        match c {
            Capability::Mcp => {
                let (peers, tools) = tokio::join!(self.peers(), self.reflected_tools());
                rows_with_peers_and_tools(c, plugin, settings, &peers, &tools)
            }
            Capability::Skills => rows_of(c, plugin, settings),
        }
    }

    /// 全部能力的当前矩阵与网关当前活跃反射工具（原子同源，避免主窗口出现瞬时「插件未启用」假象）。
    pub async fn rows_and_reflected_tools(
        &self,
    ) -> Result<(Vec<MatrixRow>, Vec<ReflectedToolInfo>), MatrixError> {
        let mut out = Vec::new();
        let mut tools = Vec::new();
        if let Some(plugin) = self.hub(Capability::Mcp).await? {
            let settings = self.settings(Capability::Mcp, &plugin).await?;
            let (peers, reflected) = tokio::join!(self.peers(), self.reflected_tools());
            let mut mcp_rows =
                rows_with_peers_and_tools(Capability::Mcp, &plugin, &settings, &peers, &reflected);
            let norm_call = build_tool_groups_normalize_call(&settings, &reflected, None, &[]);
            if let Ok(raw) = self
                .admin
                .plugin_ui_invoke_action(&plugin, MODULE, &norm_call)
                .await
                && let Some(reply) = parse_tool_groups_normalize_response(&raw)
            {
                for grp in reply.groups {
                    let mut normalized_assignment = grp.assignment;
                    if !grp.label.trim().is_empty() {
                        normalized_assignment.label = grp.label;
                    }
                    if let Some(existing) = mcp_rows
                        .iter_mut()
                        .find(|r| tool_plugin_id(&r.assignment.id) == Some(grp.plugin_id.as_str()))
                    {
                        existing.assignment = normalized_assignment;
                    } else {
                        mcp_rows.push(MatrixRow {
                            capability: Capability::Mcp,
                            plugin_id: plugin.clone(),
                            assignment: normalized_assignment,
                        });
                    }
                }
            }
            out.extend(mcp_rows);
            tools = reflected;
        }
        if self.agent.is_some() {
            if let Some(plugin) = self.hub(Capability::Skills).await? {
                let settings = self.settings(Capability::Skills, &plugin).await?;
                out.extend(self.rows_for(Capability::Skills, &plugin, &settings).await);
            }
        } else if let Ok(remote) = self.admin.remote_skills().await {
            let skills_pid = self
                .gateway_hub(Capability::Skills.slot())
                .await
                .ok()
                .flatten()
                .unwrap_or_else(|| Capability::Skills.slot().to_string());
            out.extend(rows_from_remote_skills(&skills_pid, &remote));
        }
        Ok((out, tools))
    }

    /// 全部能力的当前矩阵（尚未启用核心组件的能力跳过）。
    pub async fn rows(&self) -> Result<Vec<MatrixRow>, MatrixError> {
        Ok(self.rows_and_reflected_tools().await?.0)
    }

    /// 清理陈旧的 MCP/技能分配条目（例如已卸载工具插件的 `tool:*` 或已移除远程服务器的 `peer:*`）。
    pub async fn remove(&self, c: Capability, entry_id: &str) -> Result<Value, MatrixError> {
        let plugin = self.hub(c).await?.ok_or(MatrixError::NoHub(c.slot()))?;
        let current = self.settings(c, &plugin).await?;
        let next = if c == Capability::Mcp
            && let Some(t_pid) = tool_plugin_id(entry_id)
        {
            let reflected = self.reflected_tools().await;
            let mut extra_legacy = Vec::new();
            let norm_call = build_tool_groups_normalize_call(&current, &reflected, None, &[]);
            if let Ok(raw) = self
                .admin
                .plugin_ui_invoke_action(&plugin, MODULE, &norm_call)
                .await
                && let Some(reply) = parse_tool_groups_normalize_response(&raw)
                && let Some(grp) = reply.groups.into_iter().find(|g| g.plugin_id == t_pid)
            {
                extra_legacy = grp.legacy_ids;
            }
            remove_assignment_with_tools(&current, entry_id, &reflected, &extra_legacy)
        } else {
            remove_assignment(&current, entry_id)
        };
        match (c, &self.agent) {
            (Capability::Skills, Some(a)) => a
                .set_settings(&plugin, MODULE, next.clone())
                .map_err(|e| MatrixError::Local(e.to_string()))?,
            _ => {
                self.admin
                    .put_settings(&plugin, MODULE, &next)
                    .await
                    .map_err(|e| MatrixError::Api(e.to_string()))?;
            }
        }
        Ok(next)
    }

    /// 修改单条目的分配，同步到承载它的服务或本机环境。返回写入后的设置。
    pub async fn set(&self, c: Capability, assignment: Assignment) -> Result<Value, MatrixError> {
        self.set_batch(c, &[assignment]).await
    }

    /// 原子批量更新同一能力下的多条分配，只落盘一次。
    pub async fn set_batch(
        &self,
        c: Capability,
        assignments: &[Assignment],
    ) -> Result<Value, MatrixError> {
        if c == Capability::Skills && self.agent.is_none() {
            let current = self
                .admin
                .remote_skills()
                .await
                .map_err(|e| MatrixError::Api(e.to_string()))?;
            for assignment in assignments {
                if !current.skills.iter().any(|s| s.id == assignment.id) {
                    return Err(MatrixError::UnknownEntry(assignment.id.clone()));
                }
            }
            let merged = merge_remote_skill_assignments(&current.assignments, assignments);
            let saved = self
                .admin
                .put_remote_skill_assignments(merged)
                .await
                .map_err(|e| MatrixError::Api(e.to_string()))?;
            return Ok(json!({ "assignments": saved.assignments }));
        }
        let plugin = self.hub(c).await?.ok_or(MatrixError::NoHub(c.slot()))?;
        let current = self.settings(c, &plugin).await?;
        let (known, reflected) = match c {
            Capability::Mcp => {
                let (peers, tools) = tokio::join!(self.peers(), self.reflected_tools());
                (
                    rows_with_peers_and_tools(c, &plugin, &current, &peers, &tools),
                    tools,
                )
            }
            Capability::Skills => (rows_of(c, &plugin, &current), Vec::new()),
        };
        let mut next = current;
        for assignment in assignments {
            let entry_known = known.iter().any(|r| {
                r.assignment.id == assignment.id
                    || (tool_plugin_id(&r.assignment.id).is_some()
                        && tool_plugin_id(&r.assignment.id) == tool_plugin_id(&assignment.id))
            });
            if !entry_known {
                return Err(MatrixError::UnknownEntry(assignment.id.clone()));
            }
            if c == Capability::Mcp {
                let call =
                    build_tool_groups_normalize_call(&next, &reflected, Some(assignment), &[]);
                if let Ok(raw) = self
                    .admin
                    .plugin_ui_invoke_action(&plugin, MODULE, &call)
                    .await
                    && let Some(reply) = parse_tool_groups_normalize_response(&raw)
                {
                    if let Some(obj) = next.as_object_mut() {
                        obj.insert(
                            "assignments".into(),
                            serde_json::to_value(&reply.normalized_assignments)
                                .unwrap_or(Value::Null),
                        );
                    }
                    continue;
                }
                next = upsert_with_tools(&next, assignment, &reflected, &[]);
            } else {
                next = upsert(&next, assignment);
            }
        }
        match (c, &self.agent) {
            (Capability::Skills, Some(a)) => a
                .set_settings(&plugin, MODULE, next.clone())
                .map_err(|e| MatrixError::Local(e.to_string()))?,
            _ => {
                self.admin
                    .put_settings(&plugin, MODULE, &next)
                    .await
                    .map_err(|e| MatrixError::Api(e.to_string()))?;
            }
        }
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_default_to_global_static_and_upsert_preserves_fields() {
        let s = json!({
            "servers": [{"id": "docs"}, {"id": "lab", "label": "Lab"}],
            "assignments": [{"id": "lab", "targets": {"mode": "specific", "agents": ["claude"]}, "load_mode": "dynamic"}]
        });
        let rows = rows_of(Capability::Mcp, "mcp-hub", &s);
        assert_eq!(rows.len(), 2, "无反射工具插件时不包含任何硬编码工具行");
        assert_eq!(rows[0].assignment, default_assignment("docs", "docs"));
        assert_eq!(rows[1].assignment.load_mode, LoadMode::Dynamic);
        assert_eq!(
            rows[1].assignment.label, "Lab",
            "分配记录无名称时沿用条目名称"
        );

        let mut a = rows[0].assignment.clone();
        a.enabled = false;
        let next = upsert(&s, &a);
        assert_eq!(next["servers"], s["servers"], "其余字段原样保留");
        let after = rows_of(Capability::Mcp, "mcp-hub", &next);
        assert!(!after[0].assignment.enabled);
        assert_eq!(after[1].assignment.load_mode, LoadMode::Dynamic);
        assert!(
            rows_of(Capability::Mcp, "m", &json!({})).is_empty(),
            "零预置 MCP 服务与零硬编码工具"
        );
        let skills = rows_of(
            Capability::Skills,
            "s",
            &json!({"skills": [{"id": "pdf", "name": "PDF"}]}),
        );
        assert_eq!(skills[0].assignment.label, "PDF");
    }

    #[test]
    fn peer_rows_default_hidden_and_keep_detached_assignments() {
        let s = json!({
            "assignments": [
                {"id": "peer:corp-gpu", "targets": {"mode": "specific", "agents": ["claude"]}},
                {"id": "peer:old-node", "enabled": true}
            ]
        });
        let peers = [
            ("corp-gpu".to_string(), "公司机房".to_string()),
            ("cloud-hk".to_string(), "香港云".to_string()),
        ];
        let rows = rows_with_peers(Capability::Mcp, "mcp-hub", &s, &peers);
        let ids: Vec<&str> = rows.iter().map(|r| r.assignment.id.as_str()).collect();
        assert_eq!(ids, ["peer:corp-gpu", "peer:cloud-hk", "peer:old-node"]);
        assert_eq!(rows[0].assignment.label, "远程服务器 · 公司机房");
        assert!(rows[0].assignment.enabled, "已分配的远程服务器沿用分配记录");
        assert!(!rows[1].assignment.enabled, "未分配的远程服务器默认不可见");
        assert!(rows[2].assignment.label.contains("已移除"));
        assert!(
            rows_with_peers(Capability::Skills, "s", &s, &peers).is_empty(),
            "技能库矩阵不含远程服务器"
        );
    }

    #[test]
    fn per_agent_cell_toggle_and_column_bulk_operations_preserve_other_columns() {
        let cols = vec!["claude".to_string(), "codex".to_string(), "zed".to_string()];
        let global = default_assignment("context7", "Context7");
        assert!(is_agent_enabled_on_assignment(&global, "agent-claude"));
        assert!(!assignment_is_unassigned(&global, &cols));

        // Unchecking `codex` on a Global row narrows cleanly to `claude` + `zed`.
        let without_codex = toggle_agent_on_assignment(&global, "codex", &cols);
        assert!(is_agent_enabled_on_assignment(&without_codex, "claude"));
        assert!(!is_agent_enabled_on_assignment(&without_codex, "codex"));
        assert!(is_agent_enabled_on_assignment(&without_codex, "zed"));

        // Toggling `claude` on a disabled row enables the row specifically for `claude`.
        let disabled = Assignment {
            enabled: false,
            ..global.clone()
        };
        assert!(assignment_is_unassigned(&disabled, &cols));
        let single_on = toggle_agent_on_assignment(&disabled, "agent-claude", &cols);
        assert!(single_on.enabled);
        assert!(is_agent_enabled_on_assignment(&single_on, "claude"));
        assert!(!is_agent_enabled_on_assignment(&single_on, "codex"));

        // Bulk column enable / disable updates only rows that actually change.
        let r1 = MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: without_codex,
        };
        let r2 = MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: disabled,
        };
        let refs = vec![&r1, &r2];
        assert_eq!(column_enabled_count(&refs, "claude"), 1);
        assert_eq!(column_enabled_count(&refs, "codex"), 0);

        let enabled_batch = apply_column_bulk_toggle(&[r1.clone(), r2], "codex", &cols, true);
        assert_eq!(enabled_batch.len(), 2);
        assert!(
            enabled_batch
                .iter()
                .all(|r| is_agent_enabled_on_assignment(&r.assignment, "codex"))
        );

        let disabled_batch = apply_column_bulk_toggle(&enabled_batch, "claude", &cols, false);
        assert_eq!(disabled_batch.len(), 1);
        assert!(!is_agent_enabled_on_assignment(
            &disabled_batch[0].assignment,
            "claude"
        ));
    }

    #[test]
    fn remote_skills_rows_and_assignments_merge_cleanly() {
        let resp = RemoteSkillsResponse {
            skills: vec![
                zenpie_api::RemoteSkillSummary {
                    id: "alpha".into(),
                    name: "Alpha Skill".into(),
                    ..Default::default()
                },
                zenpie_api::RemoteSkillSummary {
                    id: "beta".into(),
                    name: "".into(),
                    ..Default::default()
                },
            ],
            assignments: vec![Assignment {
                id: "alpha".into(),
                label: "".into(),
                enabled: false,
                targets: Targets::Specific {
                    agents: vec!["claude".into()],
                },
                load_mode: LoadMode::Dynamic,
            }],
        };
        let rows = rows_from_remote_skills("skills-hub", &resp);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].assignment.label, "Alpha Skill");
        assert!(!rows[0].assignment.enabled);
        assert_eq!(rows[0].assignment.load_mode, LoadMode::Dynamic);
        assert_eq!(rows[1].assignment.label, "beta");
        assert!(rows[1].assignment.enabled);

        let merged = merge_remote_skill_assignments(
            &resp.assignments,
            &[Assignment {
                id: "beta".into(),
                label: "Beta".into(),
                enabled: true,
                targets: Targets::Global,
                load_mode: LoadMode::Static,
            }],
        );
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[1].id, "beta");
    }
}
