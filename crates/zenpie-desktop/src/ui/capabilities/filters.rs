//! 能力页分组与分类筛选枚举。

use crate::matrix::MatrixRow;
use crate::ui::state::DesktopModel;
use crate::ui::state_navigation::GLOBAL_RULES_CAPABILITY_ID;

use super::helpers::capability_group;

/// 能力页分组类别（严格与顶部分类筛选及天体仪环层一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityGroup {
    /// 远程 MCP 服务。
    Mcp,
    /// 内置联网搜索工具（`web_search` / `fetch`）。
    Search,
    /// 本机 Skills。
    Skills,
    /// 跨 Agent 全局指令（`AGENTS.md`）。
    Rules,
}

impl CapabilityGroup {
    /// 矩阵能力分组渲染固定顺序（`Rules` 作为顶层特殊规则分组在视图层追加）。
    pub const ALL: [Self; 3] = [Self::Mcp, Self::Search, Self::Skills];

    /// 稳定业务标识。
    pub const fn id(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Search => "search",
            Self::Skills => "skills",
            Self::Rules => "rules",
        }
    }

    /// 正式中文分组标题。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Mcp => "MCP",
            Self::Search => "联网搜索",
            Self::Skills => "Skills",
            Self::Rules => "规则",
        }
    }
}

/// 能力页分类筛选。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CapabilityFilter {
    /// 全部能力（MCP、联网搜索、Skills 与规则）。
    #[default]
    All,
    /// 仅 MCP 服务。
    Mcp,
    /// 仅联网搜索工具。
    Search,
    /// 仅本机 Skills。
    Skills,
    /// 仅跨 Agent 全局规则（`AGENTS.md`）。
    Rules,
}

impl CapabilityFilter {
    /// 稳定业务标识。
    pub const fn id(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Mcp => "mcp",
            Self::Search => "search",
            Self::Skills => "skills",
            Self::Rules => "rules",
        }
    }

    /// 正式中文标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Mcp => "MCP",
            Self::Search => "联网搜索",
            Self::Skills => "Skills",
            Self::Rules => "规则",
        }
    }

    /// 从分段标识解析。
    pub fn from_id(id: &str) -> Self {
        match id {
            "mcp" => Self::Mcp,
            "search" => Self::Search,
            "skills" => Self::Skills,
            "rules" => Self::Rules,
            _ => Self::All,
        }
    }

    /// 判断一行能力是否满足当前分类筛选。
    pub fn matches_row(self, row: &MatrixRow) -> bool {
        match self {
            Self::All => true,
            Self::Mcp => capability_group(row) == CapabilityGroup::Mcp,
            Self::Search => capability_group(row) == CapabilityGroup::Search,
            Self::Skills => capability_group(row) == CapabilityGroup::Skills,
            Self::Rules => false,
        }
    }

    /// 判断一等公民全局规则（`AGENTS.md`）是否满足当前分类与关键词筛选。
    pub fn matches_global_rules(self, raw_query: &str, model: &DesktopModel) -> bool {
        match self {
            Self::Mcp | Self::Search | Self::Skills => return false,
            Self::All => {
                if model.matrix_rows().is_empty() && !model.global_rules().exists {
                    return false;
                }
            }
            Self::Rules => {}
        }
        let query = raw_query.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        let path_lc = model
            .global_rules()
            .path
            .display()
            .to_string()
            .to_lowercase();
        "全局指令（agents.md）".contains(&query)
            || "agents.md".contains(&query)
            || "规则".contains(&query)
            || "rules".contains(&query)
            || GLOBAL_RULES_CAPABILITY_ID.contains(&query)
            || path_lc.contains(&query)
    }
}
