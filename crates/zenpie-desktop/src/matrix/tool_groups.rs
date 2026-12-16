//! `Slot::Tools` 工具插件单行归并、历史分配兼容迁移与主窗口/托盘同源 MCP 能力列表模型。
//!
//! - 同一 `Slot::Tools` 插件（如搜索与抓取、图像与视频生成等多工具插件）
//!   在 MCP 二维矩阵与系统托盘小窗中统一合并为单一能力条目（`tool:<plugin_id>`）。
//! - 写路径优先委托活跃 `Slot::Mcp` 插件的 `mcp-tool-groups-normalize` 动作归并旧版单工具记录
//!   （`tool:<plugin_id>::<tool_name>`）及历史裸工具名，并在本地保留基于当前反射工具集的纯函数兜底。

use std::collections::BTreeSet;

use serde::Deserialize;
use serde_json::{Value, json};
use zenpie_api::{FederationMcpService, McpServerInfo, PeerInfo, ReflectedToolInfo};
use zenpie_decl::{Assignment, LoadMode, Targets, assignments_of};

use super::{
    Capability, MatrixRow, assignment_is_unassigned, canonical_agent_id, default_assignment,
    rows_with_peers_and_tools, unassigned,
};

/// 远程服务器在 MCP 矩阵里的分配 ID 前缀（与 `Slot::Mcp` 插件约定一致）。
pub const PEER_PREFIX: &str = "peer:";

/// 工具插件在 MCP 矩阵里的分配 ID 前缀（整插件 `tool:<plugin_id>`，兼容旧版单工具 `tool:<plugin_id>::<tool_name>`）。
pub const TOOL_PREFIX: &str = "tool:";

/// 工具插件停用/卸载时的展示状态后缀（仅用于界面展示，落盘与重新启用时自动剥离）。
pub const DETACHED_PLUGIN_SUFFIX: &str = "（插件未启用）";

/// 远程服务器已移除时的展示状态后缀。
pub const REMOVED_PEER_SUFFIX: &str = "（已移除）";

/// 剥离末尾可能残留的「（已移除）」临时后缀。
pub fn strip_removed_peer_suffix(label: &str) -> &str {
    let mut s = label.trim();
    while let Some(stripped) = s.strip_suffix(REMOVED_PEER_SUFFIX) {
        s = stripped.trim();
    }
    s
}

/// 解析拉平后的远程服务器 MCP 服务分配 ID（`peer:<peer_id>/<service_id>`）。
///
/// 旧版整服务器维度 ID（`peer:<peer_id>`，不含 `/`）返回 `None`。
pub fn parse_peer_service_assignment_id(id: &str) -> Option<(&str, &str)> {
    let rest = id.trim().strip_prefix(PEER_PREFIX)?;
    let (peer_id, service_id) = rest.split_once('/')?;
    let peer_id = peer_id.trim();
    let service_id = service_id.trim();
    (!peer_id.is_empty() && !service_id.is_empty()).then_some((peer_id, service_id))
}

/// 生成远程服务器具体 MCP 服务在本地矩阵中的规范分配 ID（`peer:<peer_id>/<service_id>`）。
pub fn peer_service_assignment_id(peer_id: &str, service_id: &str) -> String {
    format!("{PEER_PREFIX}{}/{}", peer_id.trim(), service_id.trim())
}

/// 返回远程服务器的可读名称（缺省回退 `peer.id`）。
pub fn peer_display_name(peer: &PeerInfo) -> &str {
    let trimmed = peer.name.trim();
    if trimmed.is_empty() {
        peer.id.as_str()
    } else {
        trimmed
    }
}

/// 在已连接的远程服务器列表中查找具体的可用 MCP 服务。
pub fn find_peer_service<'a>(
    peers: &'a [PeerInfo],
    peer_id: &str,
    service_id: &str,
) -> Option<(&'a PeerInfo, &'a FederationMcpService)> {
    let peer = peers.iter().find(|p| p.id == peer_id && p.enabled)?;
    let svc = peer.mcp_services.iter().find(|s| s.id == service_id)?;
    Some((peer, svc))
}

/// 主窗口 MCP 矩阵与系统托盘小窗共用的单一已启用 MCP 能力摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveMcpCapability {
    /// 规范分配 ID（外部服务 `<server_id>`、工具插件 `tool:<plugin_id>` 或远程服务器 `peer:<peer_id>`）。
    pub id: String,
    /// 平实中文展示名称（同插件工具已合并为单条，如「联网搜索与网页抓取」）。
    pub label: String,
    /// 辅助说明（服务地址、包含能力摘要或远程服务器标识）。
    pub detail: String,
    /// 是否由活跃的 `Slot::Tools` 工具插件提供（`tool:*`）。
    pub is_tool_plugin: bool,
}

/// 剥离末尾可能残留的「（插件未启用）」临时后缀。
pub fn strip_detached_plugin_suffix(label: &str) -> &str {
    let mut s = label.trim();
    while let Some(stripped) = s.strip_suffix(DETACHED_PLUGIN_SUFFIX) {
        s = stripped.trim();
    }
    s
}

/// 提取 `tool:*` 分配 ID 所属的工具插件 ID（同时兼容 `tool:<plugin_id>` 与 `tool:<plugin_id>::<tool_name>`）。
pub fn tool_plugin_id(assignment_id: &str) -> Option<&str> {
    let rest = assignment_id.trim().strip_prefix(TOOL_PREFIX)?;
    rest.split("::")
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// 生成工具插件在 MCP 矩阵中的统一插件级分配 ID（`tool:<plugin_id>`）。
pub fn unified_tool_assignment_id(plugin_id: &str) -> String {
    format!("{TOOL_PREFIX}{}", plugin_id.trim())
}

/// 返回指定反射工具所属的工具插件 ID。
pub fn reflected_tool_plugin_id(tool: &ReflectedToolInfo) -> &str {
    let trimmed = tool.plugin_id.trim();
    if trimmed.is_empty() {
        tool_plugin_id(&tool.tool_id).unwrap_or_default()
    } else {
        trimmed
    }
}

/// 根据当前反射工具集推导指定插件对应的历史裸工具名（用于清理旧版单工具分配记录）。
pub(crate) fn legacy_bare_names_for_plugin_tools(
    plugin_id: &str,
    reflected_tools: &[ReflectedToolInfo],
) -> Vec<String> {
    let target = plugin_id.trim();
    if target.is_empty() {
        return Vec::new();
    }
    let mut names = Vec::new();
    for t in reflected_tools {
        if reflected_tool_plugin_id(t) != target {
            continue;
        }
        let n = t.name.trim();
        if !n.is_empty() && !names.iter().any(|existing| existing == n) {
            names.push(n.to_string());
        }
    }
    names
}

/// `Slot::Mcp` 插件 `mcp-tool-groups-normalize` 动作返回的单个工具分组项。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct NormalizedToolGroup {
    pub id: String,
    pub plugin_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub detached: bool,
    pub assignment: Assignment,
    #[serde(default)]
    pub legacy_ids: Vec<String>,
}

/// `Slot::Mcp` 插件 `mcp-tool-groups-normalize` 动作响应结构。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub struct NormalizedToolGroupsReply {
    #[serde(default)]
    pub groups: Vec<NormalizedToolGroup>,
    #[serde(default)]
    pub normalized_assignments: Vec<Assignment>,
}

/// 构造发往 `Slot::Mcp` 插件 `mcp-tool-groups-normalize` 的请求载荷。
pub fn build_tool_groups_normalize_call(
    settings: &Value,
    reflected_tools: &[ReflectedToolInfo],
    upsert: Option<&Assignment>,
    legacy_ids: &[String],
) -> Value {
    let tools_json: Vec<Value> = reflected_tools
        .iter()
        .map(|t| {
            json!({
                "plugin_id": t.plugin_id,
                "tool_id": t.tool_id,
                "plugin_name": t.plugin_name,
                "name": t.name,
                "title": t.title,
                "description": t.description,
            })
        })
        .collect();
    let mut call = json!({
        "action": "mcp-tool-groups-normalize",
        "settings": settings,
        "reflected_tools": tools_json,
    });
    if let Some(up) = upsert
        && let Ok(up_val) = serde_json::to_value(up)
    {
        call["upsert"] = up_val;
    }
    if !legacy_ids.is_empty() {
        call["legacy_ids"] = json!(legacy_ids);
    }
    call
}

/// 解析 `mcp-tool-groups-normalize` 响应载荷。
pub fn parse_tool_groups_normalize_response(val: &Value) -> Option<NormalizedToolGroupsReply> {
    let reply: NormalizedToolGroupsReply = serde_json::from_value(val.clone()).ok()?;
    if reply.groups.is_empty() && reply.normalized_assignments.is_empty() {
        val.get("normalized_assignments")?;
    }
    Some(reply)
}

fn friendly_single_tool_name(tool: &ReflectedToolInfo) -> String {
    tool.title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| tool.name.trim())
        .to_string()
}

/// 生成工具插件在矩阵与托盘中的展示名（完全由插件反射元数据 `category_label`/`plugin_name`/`title` 驱动）。
pub fn friendly_tool_plugin_label(
    plugin_id: &str,
    plugin_name: &str,
    tools: &[&ReflectedToolInfo],
) -> String {
    let cleaned_plugin = strip_detached_plugin_suffix(plugin_name);
    if !cleaned_plugin.is_empty() && cleaned_plugin != plugin_id {
        return cleaned_plugin.to_string();
    }
    if let Some(cat_label) = tools.iter().find_map(|t| {
        t.category_label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }) {
        return cat_label.to_string();
    }
    if let Some(pname) = tools.iter().find_map(|t| {
        let s = strip_detached_plugin_suffix(&t.plugin_name);
        (!s.is_empty() && s != plugin_id).then_some(s)
    }) {
        return pname.to_string();
    }
    if let [single] = tools {
        return friendly_single_tool_name(single);
    }
    plugin_id
        .strip_prefix("tools-")
        .unwrap_or(plugin_id)
        .to_string()
}

/// 生成工具插件的一句话能力摘要（优先使用插件声明的 `plugin_description`，其次按反射工具标题聚合）。
pub fn reflected_tool_summary(_plugin_id: &str, tools: &[&ReflectedToolInfo]) -> String {
    if tools.is_empty() {
        return "所属扩展工具插件当前未启用，可在右侧详情中打开插件配置或移除旧条目".to_string();
    }
    if let Some(pdesc) = tools.iter().find_map(|t| {
        (!t.plugin_description.trim().is_empty()).then_some(t.plugin_description.trim())
    }) {
        return pdesc.to_string();
    }
    match tools {
        [single] => {
            let desc = single.description.trim();
            if !desc.is_empty() {
                desc.to_string()
            } else if !single.plugin_name.trim().is_empty() {
                single.plugin_name.trim().to_string()
            } else {
                friendly_single_tool_name(single)
            }
        }
        many => {
            let names: Vec<String> = many.iter().map(|t| friendly_single_tool_name(t)).collect();
            format!(
                "包含 {} 等 {} 项能力，一次分配同步生效",
                names.join("、"),
                many.len()
            )
        }
    }
}

/// 将同一工具插件的一条或多条历史分配记录合并为单一统一 [`Assignment`]。
///
/// 与 `mcp-hub` 生效优先级保持一致：
/// 1. 若同时残留单工具记录（`tool:<pid>::*`）与统一记录（`tool:<pid>`），按单工具记录合并出当前真实运行态，
///    同时将输出 ID 归一为 `canonical_id`，待用户保存时自动清理陈旧单工具记录；
/// 2. 始终剥离陈旧的「（插件未启用）」展示后缀，避免重新启用后永久残留。
pub fn merge_tool_assignments(
    canonical_id: &str,
    default_label: &str,
    candidates: &[&Assignment],
    prefer_unified_label: bool,
) -> Assignment {
    if candidates.is_empty() {
        return unassigned(canonical_id, default_label);
    }

    let per_tool_prefix = format!("{canonical_id}::");
    let per_tool_candidates: Vec<&Assignment> = candidates
        .iter()
        .copied()
        .filter(|a| a.id.starts_with(&per_tool_prefix))
        .collect();
    let exact = candidates.iter().copied().find(|a| a.id == canonical_id);

    if per_tool_candidates.is_empty()
        && let Some(exact) = exact
    {
        let cleaned = strip_detached_plugin_suffix(&exact.label);
        let label = if cleaned.is_empty() || prefer_unified_label {
            default_label.to_string()
        } else {
            cleaned.to_string()
        };
        return Assignment {
            id: canonical_id.to_string(),
            label,
            ..exact.clone()
        };
    }

    let effective_pool: Vec<&Assignment> = if !per_tool_candidates.is_empty() {
        per_tool_candidates
    } else {
        candidates.to_vec()
    };

    let enabled = effective_pool.iter().any(|a| a.enabled);
    let active_iter: Vec<&Assignment> = if enabled {
        effective_pool
            .iter()
            .copied()
            .filter(|a| a.enabled)
            .collect()
    } else {
        effective_pool
    };

    let targets = if active_iter
        .iter()
        .any(|a| matches!(a.targets, Targets::Global))
    {
        Targets::Global
    } else {
        let mut union_agents = BTreeSet::new();
        for a in &active_iter {
            if let Targets::Specific { agents } = &a.targets {
                for agent in agents {
                    let norm = canonical_agent_id(agent);
                    if !norm.is_empty() {
                        union_agents.insert(norm);
                    }
                }
            }
        }
        Targets::Specific {
            agents: union_agents.into_iter().collect(),
        }
    };

    let load_mode = if active_iter.iter().any(|a| a.load_mode == LoadMode::Dynamic) {
        LoadMode::Dynamic
    } else {
        LoadMode::Static
    };

    let label = if prefer_unified_label {
        default_label.to_string()
    } else {
        exact
            .map(|a| strip_detached_plugin_suffix(&a.label))
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                active_iter.iter().find_map(|a| {
                    let t = strip_detached_plugin_suffix(&a.label);
                    (!t.is_empty()).then(|| t.to_string())
                })
            })
            .unwrap_or_else(|| default_label.to_string())
    };

    Assignment {
        id: canonical_id.to_string(),
        label,
        enabled,
        targets,
        load_mode,
    }
}

/// Merge base MCP rows (flattened peer MCP services + reflected extended tool plugins) with configured external MCP
/// servers, preserving any explicit assignment overrides from `mcp_settings`.
pub(crate) fn mcp_rows_with_servers(
    mcp_hub_id: &str,
    mcp_settings: &Value,
    mcp_servers: &[McpServerInfo],
    peers: &[PeerInfo],
    reflected_tools: &[ReflectedToolInfo],
) -> Vec<MatrixRow> {
    let mut rows = rows_with_peers_and_tools(
        Capability::Mcp,
        mcp_hub_id,
        mcp_settings,
        peers,
        reflected_tools,
    );
    let assigned = assignments_of(mcp_settings);
    for srv in mcp_servers {
        if rows.iter().any(|r| r.assignment.id == srv.id) {
            continue;
        }
        let fallback_label = if srv.label.trim().is_empty() {
            srv.id.as_str()
        } else {
            srv.label.trim()
        };
        let assignment = match assigned.iter().find(|a| a.id == srv.id) {
            Some(a) if a.label.trim().is_empty() => Assignment {
                label: fallback_label.to_string(),
                ..a.clone()
            },
            Some(a) => a.clone(),
            None => default_assignment(&srv.id, fallback_label),
        };
        rows.push(MatrixRow {
            capability: Capability::Mcp,
            plugin_id: mcp_hub_id.to_string(),
            assignment,
        });
    }
    rows
}

/// 以与主窗口 MCP 二维矩阵完全同源的规则汇总当前处于启用且活跃状态的全部 MCP 能力。
///
/// - 同一个活跃 `Slot::Tools` 插件（无论包含几个工具）合并计为 1 项能力；
/// - 自动排除已停用、未分配给任何 AI 工具、所属工具插件未启用或已移除的远程服务器条目；
/// - 供系统托盘小窗与任何需要准确统计已启用 MCP 数量/列表的界面直接复用。
pub fn active_mcp_capabilities(
    mcp_hub_id: &str,
    mcp_settings: &Value,
    mcp_servers: &[McpServerInfo],
    peers: &[PeerInfo],
    reflected_tools: &[ReflectedToolInfo],
    known_agents: &[String],
) -> Vec<ActiveMcpCapability> {
    let rows = mcp_rows_with_servers(
        mcp_hub_id,
        mcp_settings,
        mcp_servers,
        peers,
        reflected_tools,
    );

    let mut out = Vec::new();
    let mut seen_ids = BTreeSet::new();

    for row in rows {
        if assignment_is_unassigned(&row.assignment, known_agents) {
            continue;
        }
        let id = row.assignment.id.clone();
        if !seen_ids.insert(id.clone()) {
            continue;
        }

        if let Some(t_pid) = tool_plugin_id(&id) {
            let plugin_tools: Vec<&ReflectedToolInfo> = reflected_tools
                .iter()
                .filter(|t| reflected_tool_plugin_id(t) == t_pid)
                .collect();
            if plugin_tools.is_empty() {
                // Tool plugin is disabled or uninstalled — never count as active capability.
                continue;
            }
            let plugin_name = plugin_tools
                .iter()
                .find_map(|t| (!t.plugin_name.trim().is_empty()).then_some(t.plugin_name.trim()))
                .unwrap_or("");
            let cleaned = strip_detached_plugin_suffix(&row.assignment.label);
            let label = if cleaned.is_empty() {
                friendly_tool_plugin_label(t_pid, plugin_name, &plugin_tools)
            } else {
                cleaned.to_string()
            };
            let detail = reflected_tool_summary(t_pid, &plugin_tools);
            out.push(ActiveMcpCapability {
                id,
                label,
                detail,
                is_tool_plugin: true,
            });
        } else if let Some((peer_id, service_id)) = parse_peer_service_assignment_id(&id) {
            let Some((peer, svc)) = find_peer_service(peers, peer_id, service_id) else {
                continue;
            };
            let cleaned = strip_removed_peer_suffix(&row.assignment.label);
            let label = if !svc.label.trim().is_empty() {
                svc.label.trim().to_string()
            } else if !cleaned.is_empty() {
                cleaned.to_string()
            } else {
                service_id.to_string()
            };
            let detail = svc
                .endpoint
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("远程服务器 · {}", peer_display_name(peer)));
            out.push(ActiveMcpCapability {
                id,
                label,
                detail,
                is_tool_plugin: false,
            });
        } else if id.starts_with(PEER_PREFIX) {
            continue;
        } else {
            let srv = mcp_servers.iter().find(|s| s.id == id);
            let label = if !row.assignment.label.trim().is_empty() {
                row.assignment.label.trim().to_string()
            } else if let Some(s) = srv
                && !s.label.trim().is_empty()
            {
                s.label.trim().to_string()
            } else {
                id.clone()
            };
            let detail = srv
                .map(McpServerInfo::endpoint)
                .filter(|endpoint| !endpoint.trim().is_empty())
                .unwrap_or_else(|| id.clone());
            out.push(ActiveMcpCapability {
                id,
                label,
                detail,
                is_tool_plugin: false,
            });
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::matrix::{Targets, remove_assignment, upsert};

    #[test]
    fn reflected_tools_unify_same_plugin_search_and_fetch_and_migrate_legacy_per_tool_rows() {
        let s = json!({
            "assignments": [
                {"id": "tool:tools-web-search::web_search", "enabled": true, "targets": {"mode": "specific", "agents": ["claude"]}},
                {"id": "tool:tools-web-search::fetch", "enabled": false, "targets": {"mode": "specific", "agents": ["codex"]}},
                {"id": "tool:tools-removed::legacy_tool", "enabled": true}
            ]
        });
        let tools = vec![
            ReflectedToolInfo {
                tool_id: "tool:tools-web-search::web_search".into(),
                plugin_id: "tools-web-search".into(),
                plugin_name: "联网搜索与网页抓取".into(),
                name: "web_search".into(),
                title: Some("Web Search".into()),
                description: "Search the web".into(),
                category: Some("search".into()),
                input_schema: None,
                annotations: None,
                ..ReflectedToolInfo::default()
            },
            ReflectedToolInfo {
                tool_id: "tool:tools-web-search::fetch".into(),
                plugin_id: "tools-web-search".into(),
                plugin_name: "联网搜索与网页抓取".into(),
                name: "fetch".into(),
                title: Some("Web Fetch".into()),
                description: "Fetch web page content".into(),
                category: Some("search".into()),
                input_schema: None,
                annotations: None,
                ..ReflectedToolInfo::default()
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
                ..ReflectedToolInfo::default()
            },
        ];
        let rows = rows_with_peers_and_tools(Capability::Mcp, "mcp-hub", &s, &[], &tools);
        let ids: Vec<&str> = rows.iter().map(|r| r.assignment.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "tool:tools-web-search",
                "tool:tools-media",
                "tool:tools-removed::legacy_tool"
            ]
        );
        assert!(
            rows[0].assignment.enabled,
            "已有单工具启用的插件沿用启用状态"
        );
        assert_eq!(rows[0].assignment.label, "联网搜索与网页抓取");
        assert_eq!(
            rows[0].assignment.targets,
            Targets::Specific {
                agents: vec!["claude".into()]
            }
        );
        assert!(!rows[1].assignment.enabled, "未分配的反射工具插件默认关闭");
        assert_eq!(rows[1].assignment.label, "图像与视频生成");
        assert!(rows[2].assignment.label.contains("插件未启用"));

        // Upserting unified `tool:tools-web-search` cleans up legacy `tool:tools-web-search::*` entries.
        let saved = upsert(&s, &rows[0].assignment);
        let saved_ids: Vec<String> = assignments_of(&saved).into_iter().map(|a| a.id).collect();
        assert_eq!(
            saved_ids,
            ["tool:tools-removed::legacy_tool", "tool:tools-web-search"]
        );

        // Saving a detached row never persists `（插件未启用）`, and re-enabling restores clean label.
        let saved_detached = upsert(&saved, &rows[2].assignment);
        let detached_saved_lbl = assignments_of(&saved_detached)
            .into_iter()
            .find(|a| a.id == "tool:tools-removed::legacy_tool")
            .expect("detached entry persisted")
            .label;
        assert!(!detached_saved_lbl.contains(DETACHED_PLUGIN_SUFFIX));

        // Legacy bare `web_search` assignment is also picked up and cleaned when migrating to unified ID.
        let bare_settings = json!({
            "assignments": [
                {"id": "web_search", "enabled": true, "targets": {"mode": "specific", "agents": ["zed"]}}
            ]
        });
        let bare_rows =
            rows_with_peers_and_tools(Capability::Mcp, "mcp-hub", &bare_settings, &[], &tools);
        assert!(bare_rows[0].assignment.enabled);
        assert_eq!(
            bare_rows[0].assignment.targets,
            Targets::Specific {
                agents: vec!["zed".into()]
            }
        );
        let migrated_bare =
            crate::matrix::upsert_with_tools(&bare_settings, &bare_rows[0].assignment, &tools, &[]);
        let migrated_ids: Vec<String> = assignments_of(&migrated_bare)
            .into_iter()
            .map(|a| a.id)
            .collect();
        assert_eq!(migrated_ids, ["tool:tools-web-search"]);

        // Coexisting unified + legacy per-tool assignments reflect per-tool runtime precedence
        // (matching `mcp-hub`), and `active_mcp_capabilities` stays 100% single-source with matrix.
        let coexisting = json!({
            "servers": [{"id": "context7", "label": "Context7"}],
            "assignments": [
                {"id": "tool:tools-web-search", "enabled": false, "targets": {"mode": "global"}},
                {"id": "tool:tools-web-search::web_search", "enabled": true, "targets": {"mode": "specific", "agents": ["claude"]}},
                {"id": "tool:tools-removed::legacy_tool", "enabled": true, "targets": {"mode": "global"}}
            ]
        });
        let caps = active_mcp_capabilities(
            "mcp-hub",
            &coexisting,
            &[zenpie_api::McpServerInfo {
                id: "context7".into(),
                plugin_id: "mcp-hub".into(),
                label: "Context7".into(),
                url: "https://mcp.context7.com/mcp".into(),
                command: None,
                args: Vec::new(),
                env: Vec::new(),
                auth_pool: None,
                auth_headers: Vec::new(),
                source: None,
                canonical_slug: None,
                oauth: None,
            }],
            &[],
            &tools,
            &["claude".into(), "codex".into()],
        );
        let cap_ids: Vec<&str> = caps.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(
            cap_ids,
            ["context7", "tool:tools-web-search"],
            "active_mcp_capabilities includes enabled external server + unified active tool plugin, excluding disabled tools-media and detached tools-removed"
        );
        assert_eq!(caps[1].label, "联网搜索与网页抓取");
        assert!(caps[1].is_tool_plugin);

        assert!(
            rows_with_peers_and_tools(Capability::Skills, "s", &s, &[], &tools).is_empty(),
            "技能库矩阵不包含工具插件"
        );
    }

    #[test]
    fn legacy_generation_result_and_fetch_web_page_labels_heal_and_detach_cleanup_works() {
        let stale_settings = json!({
            "servers": [{"id": "mcp-context7", "label": "Context7"}],
            "assignments": [
                {"id": "tool:tools-media-gen", "label": "Generation Result", "enabled": true, "targets": {"mode": "global"}, "load_mode": "dynamic"},
                {"id": "tool:tools-web-search::web_search", "label": "Web Search", "enabled": true, "targets": {"mode": "global"}, "load_mode": "dynamic"},
                {"id": "tool:tools-web-search::fetch", "label": "Fetch Web Page", "enabled": true, "targets": {"mode": "global"}, "load_mode": "dynamic"},
                {"id": "generation_result", "label": "Generation Result", "enabled": true},
                {"id": "peer:removed-node", "label": "旧节点", "enabled": true}
            ]
        });

        let detached_rows =
            rows_with_peers_and_tools(Capability::Mcp, "mcp-hub", &stale_settings, &[], &[]);
        let detached_media = detached_rows
            .iter()
            .find(|r| r.assignment.id == "tool:tools-media-gen")
            .expect("detached media-gen row");
        assert!(
            detached_media
                .assignment
                .label
                .ends_with(DETACHED_PLUGIN_SUFFIX)
        );
        let detached_search = detached_rows
            .iter()
            .find(|r| r.assignment.id == "tool:tools-web-search")
            .expect("detached web-search row");
        assert!(
            detached_search
                .assignment
                .label
                .ends_with(DETACHED_PLUGIN_SUFFIX)
        );
        assert!(
            reflected_tool_summary("tools-web-search", &[]).contains("未启用"),
            "detached tool plugin must report detached summary instead of active summary"
        );
        assert!(reflected_tool_summary("tools-media-gen", &[]).contains("未启用"));

        let active_tools = vec![
            ReflectedToolInfo {
                tool_id: "tool:tools-media-gen::generate_image".into(),
                plugin_id: "tools-media-gen".into(),
                plugin_name: "生图与生视频工具".into(),
                name: "generate_image".into(),
                title: Some("Generate Image".into()),
                description: "Generate image".into(),
                category: Some("media".into()),
                input_schema: None,
                annotations: None,
                ..ReflectedToolInfo::default()
            },
            ReflectedToolInfo {
                tool_id: "tool:tools-media-gen::generate_video".into(),
                plugin_id: "tools-media-gen".into(),
                plugin_name: "生图与生视频工具".into(),
                name: "generate_video".into(),
                title: Some("Generate Video".into()),
                description: "Generate video".into(),
                category: Some("media".into()),
                input_schema: None,
                annotations: None,
                ..ReflectedToolInfo::default()
            },
            ReflectedToolInfo {
                tool_id: "tool:tools-media-gen::generation_result".into(),
                plugin_id: "tools-media-gen".into(),
                plugin_name: "生图与生视频工具".into(),
                name: "generation_result".into(),
                title: Some("Generation Result".into()),
                description: "Poll result".into(),
                category: Some("media".into()),
                input_schema: None,
                annotations: None,
                ..ReflectedToolInfo::default()
            },
        ];
        let active_rows = rows_with_peers_and_tools(
            Capability::Mcp,
            "mcp-hub",
            &stale_settings,
            &[],
            &active_tools,
        );
        let active_media = active_rows
            .iter()
            .find(|r| r.assignment.id == "tool:tools-media-gen")
            .expect("active media-gen row");
        assert_eq!(active_media.assignment.label, "生图与生视频工具");

        let norm_call = build_tool_groups_normalize_call(
            &stale_settings,
            &active_tools,
            Some(&active_media.assignment),
            &[],
        );
        assert_eq!(norm_call["action"], "mcp-tool-groups-normalize");

        let migrated = crate::matrix::upsert_with_tools(
            &stale_settings,
            &active_media.assignment,
            &active_tools,
            &[],
        );
        assert!(
            !assignments_of(&migrated)
                .iter()
                .any(|a| a.id == "generation_result"),
            "bare generation_result legacy entry must be pruned on unified upsert"
        );

        let cleaned = crate::matrix::remove_assignment_with_tools(
            &stale_settings,
            "tool:tools-media-gen",
            &active_tools,
            &[],
        );
        let cleaned = remove_assignment(&cleaned, "peer:removed-node");
        let remaining_ids: Vec<String> =
            assignments_of(&cleaned).into_iter().map(|a| a.id).collect();
        assert!(
            !remaining_ids
                .iter()
                .any(|id| id.contains("tools-media-gen") || id == "generation_result")
        );
        assert!(!remaining_ids.iter().any(|id| id == "peer:removed-node"));
        assert!(
            remaining_ids
                .iter()
                .any(|id| id == "tool:tools-web-search::web_search")
        );
    }

    #[test]
    fn legacy_bare_search_assignment_migrates_via_reflected_tools() {
        let bare_settings = json!({
            "assignments": [
                {"id": "web_search", "enabled": true, "targets": {"mode": "specific", "agents": ["zed"]}}
            ]
        });
        let tools = vec![
            ReflectedToolInfo {
                tool_id: "tool:tools-web-search::web_search".into(),
                plugin_id: "tools-web-search".into(),
                plugin_name: "联网搜索与网页抓取".into(),
                name: "web_search".into(),
                title: Some("Web Search".into()),
                description: "Search the web".into(),
                category: Some("search".into()),
                input_schema: None,
                annotations: None,
                ..ReflectedToolInfo::default()
            },
            ReflectedToolInfo {
                tool_id: "tool:tools-web-search::fetch".into(),
                plugin_id: "tools-web-search".into(),
                plugin_name: "联网搜索与网页抓取".into(),
                name: "fetch".into(),
                title: Some("Web Fetch".into()),
                description: "Fetch web page".into(),
                category: Some("search".into()),
                input_schema: None,
                annotations: None,
                ..ReflectedToolInfo::default()
            },
        ];
        let bare_rows =
            rows_with_peers_and_tools(Capability::Mcp, "mcp-hub", &bare_settings, &[], &tools);
        assert!(bare_rows[0].assignment.enabled);
        let migrated =
            crate::matrix::upsert_with_tools(&bare_settings, &bare_rows[0].assignment, &tools, &[]);
        let migrated_ids: Vec<String> = assignments_of(&migrated)
            .into_iter()
            .map(|a| a.id)
            .collect();
        assert_eq!(migrated_ids, ["tool:tools-web-search"]);
    }
}
