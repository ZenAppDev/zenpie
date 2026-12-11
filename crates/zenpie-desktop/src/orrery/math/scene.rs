//! 场景输入与“仅激活对象”投影契约。

use std::collections::HashSet;

use super::rings::RingId;

/// Agent 接管方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentTakeoverMode {
    /// 不接管：不出现在天体仪上。
    Unmanaged,
    /// 已接管（代理/托管）：出现在西侧子午弧上。
    Managed,
}

impl AgentTakeoverMode {
    #[must_use]
    pub const fn is_managed(self) -> bool {
        matches!(self, AgentTakeoverMode::Managed)
    }
}

/// 对象级状态色语义（来自 DESIGN.md Object-Scoped Status Rule）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NodeStatus {
    #[default]
    Neutral,
    Live,
    Warn,
    Err,
}

/// 工具类别（决定所在轨道环）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Mcp,
    WebSearch,
    Skill,
    Cli,
}

impl ToolKind {
    /// MCP 与联网工具落在 II 环；Skills 与 CLI 落在 III 环。
    #[must_use]
    pub const fn ring(self) -> RingId {
        match self {
            ToolKind::Mcp | ToolKind::WebSearch => RingId::RingII,
            ToolKind::Skill | ToolKind::Cli => RingId::RingIII,
        }
    }
}

/// 天体仪场景中的 Agent 输入描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrreryAgentInput {
    pub id: String,
    pub label: String,
    pub takeover: AgentTakeoverMode,
    pub selected: bool,
    /// 该 Agent 路由使用的模型密钥池 ID 列表。
    pub pool_ids: Vec<String>,
    /// 该 Agent 启用的工具 ID 列表。
    pub enabled_tool_ids: Vec<String>,
}

/// 单个 Agent 在天体仪悬停预览时的遥测元数据（不改动 `OrreryAgentInput` 结构，保持上游兼容）。
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct AgentOrreryMeta {
    /// 该 Agent 当前实时 TPS（不接管或空闲时为 `0.0`）。
    pub tps: f64,
    /// 该 Agent 最近或中位首字延迟（ms），无数据时为 `None`。
    pub ttft_ms: Option<u32>,
}

/// 天体仪场景中的单把 API Key 输入描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrreryKeyInput {
    pub id: String,
    /// `false` 表示停用：不渲染为卫星，仅计入密钥池旁 `可用/总数` 的分母。
    pub enabled: bool,
    /// 启用 Key 的状态（可用为 `Neutral`，限流为 `Warn`）。
    pub status: NodeStatus,
}

/// 天体仪场景中的模型密钥池输入描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrreryPoolInput {
    pub id: String,
    pub label: String,
    pub status: NodeStatus,
    pub keys: Vec<OrreryKeyInput>,
}

/// 天体仪场景中的工具输入描述。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrreryToolInput {
    pub id: String,
    pub label: String,
    pub kind: ToolKind,
}

/// 完整的天体仪上游业务输入。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OrrerySceneInput {
    pub agents: Vec<OrreryAgentInput>,
    pub pools: Vec<OrreryPoolInput>,
    pub tools: Vec<OrreryToolInput>,
}

/// 纯函数过滤后的“仅激活对象”投影结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveSceneProjection {
    pub agents: Vec<OrreryAgentInput>,
    pub pools: Vec<ActivePoolProjection>,
    pub tools: Vec<OrreryToolInput>,
}

/// 过滤后的激活模型密钥池及其卫星统计。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivePoolProjection {
    pub id: String,
    pub label: String,
    pub status: NodeStatus,
    /// 启用中的 Key（将渲染为环绕卫星）。
    pub satellite_keys: Vec<OrreryKeyInput>,
    /// 可用 Key 数量（停用 Key 不计入）。
    pub available_keys: usize,
    /// 密钥池内全部 Key 总数（含停用 Key）。
    pub total_keys: usize,
}

/// 严格按 `docs/specs/orrery.md` §2 规则过滤出天体仪上应显示的激活对象：
///
/// 1. 仅接管方式不是 `Unmanaged` 的 Agent 出现；
/// 2. 仅至少被一个已出现 Agent 使用的密钥池出现；
/// 3. 仅至少被一个已出现 Agent 启用的工具出现；
/// 4. 停用 Key 不生成卫星，只计入 `available_keys / total_keys`。
#[must_use]
pub fn project_active_scene(input: &OrrerySceneInput) -> ActiveSceneProjection {
    let active_agents: Vec<OrreryAgentInput> = input
        .agents
        .iter()
        .filter(|a| a.takeover.is_managed())
        .cloned()
        .collect();

    let used_pools: HashSet<&str> = active_agents
        .iter()
        .flat_map(|a| a.pool_ids.iter().map(String::as_str))
        .collect();
    let enabled_tools: HashSet<&str> = active_agents
        .iter()
        .flat_map(|a| a.enabled_tool_ids.iter().map(String::as_str))
        .collect();

    let active_pools = input
        .pools
        .iter()
        .filter(|p| used_pools.contains(p.id.as_str()))
        .map(|p| {
            let satellite_keys: Vec<OrreryKeyInput> =
                p.keys.iter().filter(|k| k.enabled).cloned().collect();
            let available_keys = satellite_keys
                .iter()
                .filter(|k| matches!(k.status, NodeStatus::Neutral | NodeStatus::Live))
                .count();
            let total_keys = p.keys.len();
            ActivePoolProjection {
                id: p.id.clone(),
                label: p.label.clone(),
                status: p.status,
                satellite_keys,
                available_keys,
                total_keys,
            }
        })
        .collect();

    let active_tools = input
        .tools
        .iter()
        .filter(|t| enabled_tools.contains(t.id.as_str()))
        .cloned()
        .collect();

    ActiveSceneProjection {
        agents: active_agents,
        pools: active_pools,
        tools: active_tools,
    }
}
