//! 能力页纯函数辅助（供视图与单元测试共用）。

use zenpie_api::McpServerInfo;
use zenpie_decl::LoadMode;

use crate::demo::{DemoAgent, DemoSkillMeta, EligibilityResult};
use crate::matrix::{
    Capability, MatrixRow, PEER_PREFIX, is_web_search_tool_id, split_remote_skill_id, split_tool_id,
};
use crate::ui::state::DesktopModel;
use crate::ui::state_navigation::GLOBAL_RULES_CAPABILITY_ID;

use super::filters::{CapabilityFilter, CapabilityGroup};
use super::{CapListItem, DrawerSnapshot};

/// 判断一行能力是否属于内置联网搜索分组（与天体仪及矩阵判定保持一致）。
pub fn is_search_capability(row: &MatrixRow) -> bool {
    row.capability == Capability::Mcp && is_web_search_tool_id(&row.assignment.id)
}

/// 将矩阵行归类到 `MCP` / `联网搜索` / `Skills` 分组。
pub fn capability_group(row: &MatrixRow) -> CapabilityGroup {
    match row.capability {
        Capability::Skills => CapabilityGroup::Skills,
        Capability::Mcp if is_search_capability(row) => CapabilityGroup::Search,
        Capability::Mcp => CapabilityGroup::Mcp,
    }
}

/// 按 `MCP` / `联网搜索` / `Skills` 分组整理可见行（严格保留组内原始稳定顺序，过滤空组）。
pub fn grouped_capability_rows(rows: &[MatrixRow]) -> Vec<(CapabilityGroup, Vec<MatrixRow>)> {
    let mut out = Vec::new();
    for group in CapabilityGroup::ALL {
        let items: Vec<MatrixRow> = rows
            .iter()
            .filter(|row| capability_group(row) == group)
            .cloned()
            .collect();
        if !items.is_empty() {
            out.push((group, items));
        }
    }
    out
}

/// 按分类与关键词筛选能力行，严格保留原始列表顺序（状态变化不重排）。
pub fn filter_capability_rows(
    model: &DesktopModel,
    filter: CapabilityFilter,
    raw_query: &str,
) -> Vec<MatrixRow> {
    let query = raw_query.trim().to_lowercase();
    model
        .matrix_rows()
        .iter()
        .filter(|row| {
            if !filter.matches_row(row) {
                return false;
            }
            if query.is_empty() {
                return true;
            }
            let name = capability_display_name(row, model).to_lowercase();
            let id = row.assignment.id.to_lowercase();
            let group_label = capability_group(row).label().to_lowercase();
            let source = capability_drawer_subtitle(row, model).to_lowercase();
            let row_sub = capability_row_subtitle(row, model).to_lowercase();
            name.contains(&query)
                || id.contains(&query)
                || group_label.contains(&query)
                || source.contains(&query)
                || row_sub.contains(&query)
        })
        .cloned()
        .collect()
}

/// 统计 `(至少被一个已接管 Agent 分配的能力数, 能力总数)`。
pub fn capability_assigned_counts(model: &DesktopModel) -> (usize, usize) {
    let total = model.matrix_rows().len();
    let assigned = model
        .matrix_rows()
        .iter()
        .filter(|row| is_row_assigned_to_any_managed(model, row))
        .count();
    (assigned, total)
}

/// 判断一项能力是否至少分配给了一个已接管且支持该能力的 Agent。
pub fn is_row_assigned_to_any_managed(model: &DesktopModel, row: &MatrixRow) -> bool {
    model.managed_agents().into_iter().any(|agent| {
        matches!(
            model
                .eligibility()
                .check(&agent.agent_id, row.capability, &row.assignment.id),
            EligibilityResult::Eligible
        ) && row.assignment.visible_to(Some(&agent.agent_id))
    })
}

/// 生成某项能力在目标 Agent 原生配置中的 `(配置文件路径, 写入键路径)`。
pub fn agent_write_location(agent: &DemoAgent, row: &MatrixRow) -> (String, String) {
    match row.capability {
        Capability::Mcp => {
            let file = agent
                .config_path
                .clone()
                .unwrap_or_else(|| format!("~/.config/{}/settings.json", agent.agent_id));
            let key = match agent.agent_id.as_str() {
                "zed" => format!("context_servers.{}", row.assignment.id),
                "codex" => format!("mcp_servers.{}", row.assignment.id),
                "opencode" => format!("mcp.{}", row.assignment.id),
                _ => format!("mcpServers.{}", row.assignment.id),
            };
            (file, key)
        }
        Capability::Skills => {
            let skills_root = agent
                .private_state
                .skills_dir
                .clone()
                .unwrap_or_else(|| format!("~/.{}/skills", agent.agent_id));
            let file = format!("{skills_root}/{}", row.assignment.id);
            (file, "SKILL.md".to_string())
        }
    }
}

/// 将本机 Skill 完整路径压缩为清晰可区分的相对路径（如 `skills/rust-review`）。
pub fn compact_skill_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_manifest = trimmed
        .strip_suffix("/SKILL.md")
        .or_else(|| trimmed.strip_suffix("/skill.md"))
        .unwrap_or(trimmed);
    if let Some(idx) = without_manifest.find("skills/") {
        return without_manifest[idx..].to_string();
    }
    without_manifest.to_string()
}

/// 智能截断 JSON / TOML 键路径：优先完整保留末级键名（如 `….my-unique-server`），
/// 极端超长单段则中部截断并保留可区分的尾部字符，绝不从末尾硬切掉末级键名。
#[must_use]
pub fn smart_truncate_key_path(key_path: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if key_path.chars().count() <= max_chars {
        return key_path.to_owned();
    }
    if max_chars == 1 {
        return "…".to_owned();
    }

    if let Some((prefix, tail)) = key_path.rsplit_once('.')
        && !tail.is_empty()
    {
        let tail_chars = tail.chars().count();
        // 优先保留尽量多的前缀字符 + `….` + 完整末级键
        if tail_chars + 2 <= max_chars {
            let head_budget = max_chars - tail_chars - 2;
            if head_budget >= 3 {
                let head: String = prefix.chars().take(head_budget).collect();
                return format!("{head}….{tail}");
            }
            return format!("….{tail}");
        }
    }

    // 单段超长或末级键本身超过预算：保留约 2/3 尾部区分后缀
    let chars: Vec<char> = key_path.chars().collect();
    let budget = max_chars - 1;
    let head_len = if budget >= 4 { budget / 3 } else { 0 };
    let tail_len = budget - head_len;
    let mut out = String::with_capacity(key_path.len());
    for &ch in &chars[..head_len] {
        out.push(ch);
    }
    out.push('…');
    for &ch in &chars[chars.len() - tail_len..] {
        out.push(ch);
    }
    out
}

pub(super) fn flatten_capability_items(
    groups: &[(CapabilityGroup, Vec<MatrixRow>)],
) -> Vec<CapListItem> {
    let cap = groups.iter().map(|(_, rows)| 1 + rows.len()).sum();
    let mut out = Vec::with_capacity(cap);
    for (group, rows) in groups {
        out.push(CapListItem::GroupHeader {
            group: *group,
            count: rows.len(),
        });
        for row in rows {
            out.push(CapListItem::Row(row.clone()));
        }
    }
    out
}

pub(super) fn responsive_agent_strip_cap(viewport_w: f32, drawer_open: bool) -> usize {
    let eff = if drawer_open {
        (viewport_w - 468.0).max(400.0)
    } else {
        viewport_w
    };
    if eff >= 1320.0 {
        8
    } else if eff >= 760.0 {
        6
    } else if eff >= 620.0 {
        4
    } else {
        3
    }
}

pub(super) fn current_drawer_snapshot(model: &DesktopModel) -> Option<DrawerSnapshot> {
    if model.intake_drawer().is_some() {
        return Some(DrawerSnapshot::Intake);
    }
    if model.is_search_drawer_open() {
        return Some(DrawerSnapshot::SearchConfig);
    }
    if !model.capabilities_drawer_open {
        return None;
    }
    if model.capabilities_selected_ids.len() > 1 {
        Some(DrawerSnapshot::Batch)
    } else if model.capabilities_selected_ids.len() == 1 {
        if model.capabilities_selected_ids[0] == GLOBAL_RULES_CAPABILITY_ID {
            Some(DrawerSnapshot::GlobalRules)
        } else {
            model
                .find_matrix_row_by_id(&model.capabilities_selected_ids[0])
                .cloned()
                .map(DrawerSnapshot::Single)
        }
    } else {
        None
    }
}

pub(super) fn load_mode_short_label(mode: LoadMode) -> &'static str {
    match mode {
        LoadMode::Static => "常驻",
        LoadMode::Dynamic => "按需",
        _ => "常驻",
    }
}

pub(super) fn format_batch_subtitle(selected_ids: &[String]) -> String {
    const MAX_LISTED: usize = 5;
    if selected_ids.len() <= MAX_LISTED {
        selected_ids.join("、")
    } else {
        let head = selected_ids[..MAX_LISTED].join("、");
        format!("{head} 等 {} 项", selected_ids.len())
    }
}

pub(super) fn primary_pending_agent_id(model: &DesktopModel) -> Option<String> {
    model
        .pending_assignments()
        .first()
        .map(|p| p.agent_id.clone())
        .or_else(|| {
            model
                .managed_agents()
                .into_iter()
                .find(|a| a.pending_sync)
                .map(|a| a.agent_id.clone())
        })
}

pub(super) fn capability_display_name(row: &MatrixRow, model: &DesktopModel) -> String {
    if !row.assignment.label.trim().is_empty() {
        let (clean, _) =
            crate::matrix::strip_disabled_plugin_suffix(&row.assignment.id, &row.assignment.label);
        return clean.trim().to_string();
    }
    if row.capability == Capability::Skills
        && let Some(skill) = find_skill_meta(model, &row.assignment.id)
        && !skill.name.trim().is_empty()
    {
        return skill.name.clone();
    }
    if row.capability == Capability::Mcp
        && let Some(server) = find_mcp_server(model, &row.assignment.id)
        && !server.label.trim().is_empty()
    {
        return server.label.clone();
    }
    row.assignment.id.clone()
}

pub(super) fn find_mcp_server<'a>(model: &'a DesktopModel, id: &str) -> Option<&'a McpServerInfo> {
    model.mcp_servers().iter().find(|s| s.id == id)
}

pub(super) fn find_skill_meta<'a>(model: &'a DesktopModel, id: &str) -> Option<&'a DemoSkillMeta> {
    model.skills().iter().find(|s| s.id == id)
}

pub(super) fn latest_mcp_trace_latency_ms(model: &DesktopModel, tool_id: &str) -> Option<u64> {
    model
        .trace_rows()
        .iter()
        .filter(|tr| tr.kind == "mcp" && tr.total_ms > 0)
        .filter(|tr| {
            tr.target == tool_id
                || tr.target.starts_with(&format!("{tool_id}/"))
                || tr.hops.iter().any(|h| {
                    h.target == "mcp"
                        && h.model
                            .as_deref()
                            .is_some_and(|m| m == tool_id || m.starts_with(&format!("{tool_id}/")))
                })
        })
        .max_by_key(|tr| tr.started_at_ms)
        .map(|tr| tr.total_ms)
}

/// 将内置搜索引擎密钥池翻译为用户可读标签（避免暴露 `mcp-hub/<pool>` 内部 ID）。
pub(crate) fn search_pool_display_label(display_name: &str) -> String {
    format!("{display_name} 密钥池")
}

/// 列表行副标题：展示真实命令 / URL / 紧凑相对技能路径（不再重复无意义的 `MCP` / `Skill` 标签）。
pub fn capability_row_subtitle(row: &MatrixRow, model: &DesktopModel) -> String {
    match row.capability {
        Capability::Mcp => {
            if is_search_capability(row) {
                let tool_name = split_tool_id(&row.assignment.id).map(|(_, name)| name);
                if tool_name == Some("web_search") {
                    let sources: Vec<&str> = model
                        .mcp_search()
                        .sources
                        .iter()
                        .filter(|s| s.enabled)
                        .map(|s| s.id.as_str())
                        .collect();
                    if !sources.is_empty() {
                        return sources.join("、");
                    }
                }
                tool_name.unwrap_or(&row.assignment.id).to_string()
            } else if let Some((plugin, name)) = split_tool_id(&row.assignment.id) {
                format!("{plugin}::{name}")
            } else if let Some(peer) = row.assignment.id.strip_prefix(PEER_PREFIX) {
                format!("peer:{peer}")
            } else if let Some(server) = find_mcp_server(model, &row.assignment.id) {
                strip_url_scheme(&server.url)
            } else {
                format!("{}/{}", row.plugin_id, row.assignment.id)
            }
        }
        Capability::Skills => {
            if let Some((node_id, skill_id)) = split_remote_skill_id(&row.assignment.id) {
                return format!("{node_id}::{skill_id}");
            }
            let full = find_skill_meta(model, &row.assignment.id)
                .map(|s| s.source_path.as_str())
                .unwrap_or("");
            if full.is_empty() {
                format!("skills/{}", row.assignment.id)
            } else {
                compact_skill_path(full)
            }
        }
    }
}

pub(super) fn capability_drawer_subtitle(row: &MatrixRow, model: &DesktopModel) -> String {
    match row.capability {
        Capability::Mcp => {
            if let Some((plugin, name)) = split_tool_id(&row.assignment.id) {
                format!("{plugin}/{name}")
            } else if let Some(peer) = row.assignment.id.strip_prefix(PEER_PREFIX) {
                format!("peer:{peer}")
            } else if let Some(server) = find_mcp_server(model, &row.assignment.id) {
                server.url.clone()
            } else {
                format!("{}/{}", row.plugin_id, row.assignment.id)
            }
        }
        Capability::Skills => {
            if let Some((node_id, skill_id)) = split_remote_skill_id(&row.assignment.id) {
                return format!("{node_id}::{skill_id}");
            }
            find_skill_meta(model, &row.assignment.id)
                .map(|s| s.source_path.clone())
                .unwrap_or_else(|| format!("~/.zenpie/skills/{}/SKILL.md", row.assignment.id))
        }
    }
}

fn strip_url_scheme(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed)
        .to_string()
}
