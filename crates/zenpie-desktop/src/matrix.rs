//! 能力分配二维矩阵控制器与纯函数模型（02-layout.md §4.1，E2E-DESKTOP-002）。
//!
//! 每个条目包含三个控制维度：是否启用（`enabled`）× 分配给哪些 AI 工具（`targets`）× 常驻或按需加载（`load_mode`），
//! 统一保存在核心组件模块设置里的 `assignments`（`zenpie_decl::Assignment`）。
//!
//! - MCP（含所有活跃 `Slot::Tools` 插件动态反射出的 `tool:<plugin_id>::<name>` 工具）在本地服务或当前服务器运行：
//!   经管理接口写入插件设置后广播 `plugin.settings_changed`；
//! - 远程服务器导出的 MCP 工具（08-multi-instance-federation.md §5.1）按服务器生成 `peer:<peer_id>` 行，
//!   未分配时默认不加载（§7.3：新增远程服务器不会自动扩大任何 AI 工具的可见范围）；
//! - 技能库在本机运行：写入内嵌 `zenpie-agent` 的插件设置并持久化落盘，下次 `list-index` 即刻生效。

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
            Capability::Mcp => "MCP 服务",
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

/// 远程服务器在 MCP 矩阵里的分配 ID 前缀（与 `Slot::Mcp` 插件约定一致）。
pub const PEER_PREFIX: &str = "peer:";

/// `Slot::Tools` 工具插件在 MCP 矩阵里的分配 ID 前缀（`tool:<plugin_id>::<tool_name>`）。
pub const TOOL_PREFIX: &str = "tool:";

// ---- 桌面端补充（上游没有）：联网搜索工具在界面上单独成组 ----

/// 提供联网搜索与正文抓取工具的 `Slot::Tools` 插件 id。
pub const WEB_SEARCH_PLUGIN_ID: &str = "tools-web-search";

/// 反射工具行 `tool:<plugin_id>::<name>` 拆成 `(plugin_id, name)`；不是反射工具时返回 `None`。
pub fn split_tool_id(id: &str) -> Option<(&str, &str)> {
    id.strip_prefix(TOOL_PREFIX)?.split_once("::")
}

/// 是否为联网搜索插件反射出的工具（`web_search` / `fetch` 等）。
pub fn is_web_search_tool_id(id: &str) -> bool {
    split_tool_id(id).is_some_and(|(plugin, _)| plugin == WEB_SEARCH_PLUGIN_ID)
}

/// 远程节点技能在单一工作台能力矩阵里的分配 ID 前缀（`peer-skill:<node_id>::<skill_id>`）。
pub const REMOTE_SKILL_PREFIX: &str = "peer-skill:";

/// 已保存分配但来源工具插件当前未启用或不再导出该工具时的展示后缀。
pub const DISABLED_PLUGIN_SUFFIX: &str = "（插件未启用）";

/// 若为反射插件工具且标签带 [`DISABLED_PLUGIN_SUFFIX`] 后缀，剥离后缀并标记不可用。
pub fn strip_disabled_plugin_suffix<'a>(tool_id: &str, label: &'a str) -> (&'a str, bool) {
    if !tool_id.starts_with(TOOL_PREFIX) {
        return (label, false);
    }
    match label.strip_suffix(DISABLED_PLUGIN_SUFFIX) {
        Some(base) => (base, true),
        None => (label, false),
    }
}

/// 判断矩阵行是否为当前不可用的反射插件工具（仅作用于 `tool:*` 反射行，绝不误伤普通 MCP/技能名称）。
pub fn is_disabled_plugin_tool_row(row: &MatrixRow) -> bool {
    strip_disabled_plugin_suffix(&row.assignment.id, &row.assignment.label).1
}

/// 构造远程节点技能在统一能力矩阵里的稳定 ID。
pub fn remote_skill_matrix_id(node_id: &str, skill_id: &str) -> String {
    format!("{REMOTE_SKILL_PREFIX}{node_id}::{skill_id}")
}

/// 将远程节点技能行 `peer-skill:<node_id>::<skill_id>` 拆成 `(node_id, skill_id)`。
pub fn split_remote_skill_id(id: &str) -> Option<(&str, &str)> {
    id.strip_prefix(REMOTE_SKILL_PREFIX)?.split_once("::")
}

fn default_assignment(id: &str, label: &str) -> Assignment {
    Assignment {
        id: id.to_string(),
        label: label.to_string(),
        enabled: true,
        targets: Targets::Global,
        load_mode: LoadMode::Static,
    }
}

/// 未分配时的默认值：外部 MCP 服务与技能为「全部 AI 工具、常驻加载」；
/// 动态反射的 `Slot::Tools` 工具（`tool:*`）与远程服务器工具（`peer:*`，08 规范 §7.3）默认关闭，需在矩阵中显式开启。
fn unassigned(id: &str, label: &str) -> Assignment {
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
/// 每个反射工具生成 `tool:<plugin_id>::<name>` 行（未分配时默认关闭）；
/// 已有分配记录但对应工具插件已停用/卸载的 `tool:*` 行也会保留并标记「插件未启用」，便于查看与清理。
pub fn rows_with_peers_and_tools(
    capability: Capability,
    plugin_id: &str,
    settings: &Value,
    peers: &[(String, String)],
    reflected_tools: &[ReflectedToolInfo],
) -> Vec<MatrixRow> {
    struct MatrixEntry {
        id: String,
        label: String,
        force_label: bool,
    }

    let (list, label_key) = match capability {
        Capability::Mcp => ("servers", "label"),
        Capability::Skills => ("skills", "name"),
    };
    let mut entries: Vec<MatrixEntry> = settings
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
            Some(MatrixEntry {
                id,
                label,
                force_label: false,
            })
        })
        .collect();
    let assigned = assignments_of(settings);
    if capability == Capability::Mcp {
        let mut tool_rows: Vec<MatrixEntry> = Vec::new();
        for tool in reflected_tools {
            let tid = tool.tool_id.trim();
            if tid.is_empty() || tool_rows.iter().any(|existing| existing.id == tid) {
                continue;
            }
            let display = tool
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| Some(tool.name.trim()).filter(|s| !s.is_empty()))
                .unwrap_or(tid)
                .to_string();
            tool_rows.push(MatrixEntry {
                id: tid.to_string(),
                label: display,
                force_label: true,
            });
        }
        for a in &assigned {
            if let Some(rest) = a.id.strip_prefix(TOOL_PREFIX)
                && !tool_rows.iter().any(|existing| existing.id == a.id)
            {
                let base = if a.label.trim().is_empty() {
                    rest.split("::").last().unwrap_or(rest)
                } else {
                    a.label.trim()
                };
                let label = if base.ends_with(DISABLED_PLUGIN_SUFFIX) {
                    base.to_string()
                } else {
                    format!("{base}{DISABLED_PLUGIN_SUFFIX}")
                };
                tool_rows.push(MatrixEntry {
                    id: a.id.clone(),
                    label,
                    force_label: true,
                });
            }
        }
        entries.extend(tool_rows);

        let mut peer_ids: Vec<MatrixEntry> = peers
            .iter()
            .map(|(id, name)| MatrixEntry {
                id: format!("{PEER_PREFIX}{id}"),
                label: format!("远程服务器 · {name}"),
                force_label: false,
            })
            .collect();
        for a in &assigned {
            if let Some(id) = a.id.strip_prefix(PEER_PREFIX)
                && !peer_ids.iter().any(|existing| existing.id == a.id)
            {
                peer_ids.push(MatrixEntry {
                    id: a.id.clone(),
                    label: format!("远程服务器 · {id}（已移除）"),
                    force_label: true,
                });
            }
        }
        entries.extend(peer_ids);
    }
    entries
        .into_iter()
        .map(|entry| MatrixRow {
            capability,
            plugin_id: plugin_id.to_string(),
            assignment: match assigned.iter().find(|a| a.id == entry.id) {
                Some(a) if entry.force_label || a.label.is_empty() => Assignment {
                    label: entry.label.clone(),
                    ..a.clone()
                },
                Some(a) => a.clone(),
                None => unassigned(&entry.id, &entry.label),
            },
        })
        .collect()
}

/// 写入（覆盖同 id）一条分配，其余设置字段原样保留（纯函数）。
pub fn upsert(settings: &Value, assignment: &Assignment) -> Value {
    let mut out = if settings.is_object() {
        settings.clone()
    } else {
        json!({})
    };
    let mut list = assignments_of(settings);
    match list.iter_mut().find(|a| a.id == assignment.id) {
        Some(a) => *a = assignment.clone(),
        None => list.push(assignment.clone()),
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

    /// 全部能力的当前矩阵（尚未启用核心组件的能力跳过）。
    pub async fn rows(&self) -> Result<Vec<MatrixRow>, MatrixError> {
        let mut out = Vec::new();
        if let Some(plugin) = self.hub(Capability::Mcp).await? {
            let settings = self.settings(Capability::Mcp, &plugin).await?;
            out.extend(self.rows_for(Capability::Mcp, &plugin, &settings).await);
        }
        if self.agent.is_some() {
            if let Some(plugin) = self.hub(Capability::Skills).await? {
                let settings = self.settings(Capability::Skills, &plugin).await?;
                out.extend(self.rows_for(Capability::Skills, &plugin, &settings).await);
            }
        } else if let Ok(remote) = self.admin.remote_skills().await {
            out.extend(rows_from_remote_skills("skills-hub", &remote));
        }
        Ok(out)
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
        let known = self.rows_for(c, &plugin, &current).await;
        let mut next = current;
        for assignment in assignments {
            if !known.iter().any(|r| r.assignment.id == assignment.id) {
                return Err(MatrixError::UnknownEntry(assignment.id.clone()));
            }
            next = upsert(&next, assignment);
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
    fn reflected_tools_render_dynamically_opt_in_and_keep_detached_assignments() {
        let s = json!({
            "assignments": [
                {"id": "tool:tools-web-search::web_search", "enabled": true, "targets": {"mode": "specific", "agents": ["claude"]}},
                {"id": "tool:tools-removed::legacy_tool", "enabled": true}
            ]
        });
        let tools = vec![
            ReflectedToolInfo {
                tool_id: "tool:tools-web-search::web_search".into(),
                plugin_id: "tools-web-search".into(),
                plugin_name: "联网搜索".into(),
                name: "web_search".into(),
                title: Some("Web Search".into()),
                description: "Search the web".into(),
                category: Some("search".into()),
                input_schema: None,
                annotations: None,
            },
            ReflectedToolInfo {
                tool_id: "tool:tools-media::generate_image".into(),
                plugin_id: "tools-media".into(),
                plugin_name: "图像与视频生成".into(),
                name: "generate_image".into(),
                title: Some("Generate Image".into()),
                description: "Generate images via active provider plugins".into(),
                category: Some("media".into()),
                input_schema: None,
                annotations: None,
            },
        ];
        let rows = rows_with_peers_and_tools(Capability::Mcp, "mcp-hub", &s, &[], &tools);
        let ids: Vec<&str> = rows.iter().map(|r| r.assignment.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "tool:tools-web-search::web_search",
                "tool:tools-media::generate_image",
                "tool:tools-removed::legacy_tool"
            ]
        );
        assert!(rows[0].assignment.enabled, "已有分配的工具沿用启用状态");
        assert!(!rows[1].assignment.enabled, "未分配的反射工具默认关闭");
        assert_eq!(rows[1].assignment.label, "Generate Image");
        assert!(rows[2].assignment.label.contains("插件未启用"));
        assert!(
            rows_with_peers_and_tools(Capability::Skills, "s", &s, &[], &tools).is_empty(),
            "技能库矩阵不包含 Slot::Tools 反射工具"
        );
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

    #[test]
    fn web_search_tool_ids_are_recognized_by_plugin_not_by_name() {
        assert_eq!(
            split_tool_id("tool:tools-web-search::fetch"),
            Some(("tools-web-search", "fetch"))
        );
        assert!(is_web_search_tool_id("tool:tools-web-search::web_search"));
        assert!(!is_web_search_tool_id("tool:tools-media::web_search"));
        assert!(!is_web_search_tool_id("web_search"));
        assert_eq!(split_tool_id("peer:hk-gpu"), None);
    }

    #[test]
    fn disabled_plugin_tool_and_removed_peer_preserve_status_suffix_even_with_saved_label() {
        let settings = json!({
            "servers": [],
            "assignments": [
                {
                    "id": "tool:tools-legacy::old_action",
                    "label": "Old Action",
                    "enabled": true,
                    "targets": { "mode": "global" },
                    "load_mode": "static"
                },
                {
                    "id": "peer:removed-node",
                    "label": "旧节点",
                    "enabled": true,
                    "targets": { "mode": "global" },
                    "load_mode": "static"
                }
            ]
        });
        let rows = rows_with_peers_and_tools(Capability::Mcp, "mcp-hub", &settings, &[], &[]);
        let tool_row = rows
            .iter()
            .find(|r| r.assignment.id == "tool:tools-legacy::old_action")
            .expect("disabled tool row preserved");
        assert_eq!(tool_row.assignment.label, "Old Action（插件未启用）");

        let peer_row = rows
            .iter()
            .find(|r| r.assignment.id == "peer:removed-node")
            .expect("removed peer row preserved");
        assert_eq!(
            peer_row.assignment.label,
            "远程服务器 · removed-node（已移除）"
        );
    }

    #[test]
    fn remote_skill_matrix_id_round_trips() {
        let mid = remote_skill_matrix_id("hk-gpu", "code-review");
        assert_eq!(mid, "peer-skill:hk-gpu::code-review");
        assert_eq!(split_remote_skill_id(&mid), Some(("hk-gpu", "code-review")));
        assert_eq!(split_remote_skill_id("peer:hk-gpu"), None);
        assert_eq!(split_remote_skill_id("peer-skill::bad"), None);
    }
}
