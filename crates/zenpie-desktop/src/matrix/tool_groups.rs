//! `Slot::Tools` 工具插件单行归并、历史分配兼容迁移与主窗口/托盘同源 MCP 能力列表模型。
//!
//! - 同一 `Slot::Tools` 插件（如 `tools-web-search` 的 `web_search`+`fetch`、`tools-media-gen` 的生图+生视频）
//!   在 MCP 二维矩阵与系统托盘小窗中统一合并为单一能力条目（`tool:<plugin_id>`）。
//! - 兼容读取旧版单工具分配记录（`tool:<plugin_id>::<tool_name>`）及更早的裸工具名（`web_search`/`fetch`），
//!   写入统一插件级记录时自动清理陈旧条目并剥离临时状态后缀，避免与 `mcp-hub` 优先级漂移。

use std::collections::BTreeSet;

use serde_json::Value;
use zenpie_api::{McpServerInfo, ReflectedToolInfo};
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

/// 返回已知官方工具插件对应的历史裸工具名（用于兼容旧版 `assignments` 迁移与清理）。
pub(crate) fn legacy_bare_tool_names(plugin_id: &str) -> &'static [&'static str] {
    match plugin_id.trim() {
        "tools-web-search" => &["web_search", "fetch"],
        "tools-media-gen" | "tools-media" => &["generate_image", "generate_video"],
        _ => &[],
    }
}

fn friendly_single_tool_name(tool: &ReflectedToolInfo) -> String {
    match tool.name.trim() {
        "web_search" => "实时网页搜索".to_string(),
        "fetch" => "网页正文抓取".to_string(),
        "generate_image" => "AI 图像生成".to_string(),
        "generate_video" => "AI 视频生成".to_string(),
        other => tool
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(other)
            .to_string(),
    }
}

/// 生成工具插件在矩阵与托盘中的自然中文展示名（例如将 `tools-web-search` 的搜索与抓取合称为「联网搜索与网页抓取」）。
pub fn friendly_tool_plugin_label(
    plugin_id: &str,
    plugin_name: &str,
    tools: &[&ReflectedToolInfo],
) -> String {
    let has_search = tools.iter().any(|t| t.name == "web_search");
    let has_fetch = tools.iter().any(|t| t.name == "fetch");
    if plugin_id == "tools-web-search" || (has_search && has_fetch) {
        return "联网搜索与网页抓取".to_string();
    }
    let cleaned_plugin = strip_detached_plugin_suffix(plugin_name);
    if !cleaned_plugin.is_empty() && cleaned_plugin != plugin_id {
        return cleaned_plugin.to_string();
    }
    let has_image = tools.iter().any(|t| t.name == "generate_image");
    let has_video = tools.iter().any(|t| t.name == "generate_video");
    if plugin_id == "tools-media-gen" || (has_image && has_video) {
        return "图像与视频生成".to_string();
    }
    if let [single] = tools {
        return friendly_single_tool_name(single);
    }
    if !cleaned_plugin.is_empty() {
        return cleaned_plugin.to_string();
    }
    plugin_id.to_string()
}

/// 生成工具插件的一句话平实中文能力摘要（MCP 矩阵行副标题与托盘小窗共用）。
pub fn reflected_tool_summary(plugin_id: &str, tools: &[&ReflectedToolInfo]) -> String {
    let has_search = tools.iter().any(|t| t.name == "web_search");
    let has_fetch = tools.iter().any(|t| t.name == "fetch");
    if plugin_id == "tools-web-search" || (has_search && has_fetch) {
        return "包含实时网页搜索与网页正文抓取两项能力，一次开关同步生效".to_string();
    }
    let has_image = tools.iter().any(|t| t.name == "generate_image");
    let has_video = tools.iter().any(|t| t.name == "generate_video");
    if has_image && has_video {
        return "包含 AI 图像生成与 AI 视频生成两项能力，一次分配同步生效".to_string();
    }
    match tools {
        [] => "所属扩展工具插件当前未启用，可在右侧详情中打开插件配置或停用本条目".to_string(),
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

pub(crate) fn is_legacy_single_tool_label(label: &str) -> bool {
    matches!(
        strip_detached_plugin_suffix(label)
            .to_ascii_lowercase()
            .as_str(),
        "" | "web search"
            | "web_search"
            | "fetch"
            | "web fetch"
            | "generate image"
            | "generate_image"
            | "generate video"
            | "generate_video"
    )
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
        let label = if cleaned.is_empty()
            || (prefer_unified_label && is_legacy_single_tool_label(cleaned))
        {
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
            .filter(|s| !s.is_empty() && !is_legacy_single_tool_label(s))
            .map(str::to_string)
            .or_else(|| {
                active_iter.iter().find_map(|a| {
                    let t = strip_detached_plugin_suffix(&a.label);
                    (!t.is_empty() && !is_legacy_single_tool_label(t)).then(|| t.to_string())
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

/// 以与主窗口 MCP 二维矩阵完全同源的规则汇总当前处于启用且活跃状态的全部 MCP 能力。
///
/// - 同一个活跃 `Slot::Tools` 插件（无论包含几个工具）合并计为 1 项能力；
/// - 自动排除已停用、未分配给任何 AI 工具、所属工具插件未启用或已移除的远程服务器条目；
/// - 供系统托盘小窗与任何需要准确统计已启用 MCP 数量/列表的界面直接复用。
pub fn active_mcp_capabilities(
    mcp_hub_id: &str,
    mcp_settings: &Value,
    mcp_servers: &[McpServerInfo],
    peers: &[(String, String)],
    reflected_tools: &[ReflectedToolInfo],
    known_agents: &[String],
) -> Vec<ActiveMcpCapability> {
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
        } else if let Some(peer_id) = id.strip_prefix(PEER_PREFIX) {
            if !peers.iter().any(|(pid, _)| pid == peer_id) {
                continue;
            }
            let label = if row.assignment.label.trim().is_empty() {
                format!("远程服务器 · {peer_id}")
            } else {
                row.assignment.label.trim().to_string()
            };
            let detail = format!("远程服务器（{peer_id}）");
            out.push(ActiveMcpCapability {
                id,
                label,
                detail,
                is_tool_plugin: false,
            });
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
                .map(|s| s.url.trim())
                .filter(|u| !u.is_empty())
                .map(str::to_string)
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
