//! 8 类槽位与基数约束（01-architecture.md §1.1）。

use serde::{Deserialize, Serialize};

/// 插件槽位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Slot {
    /// 唯一路由总控。
    Router,
    /// 唯一 MCP 总控。
    Mcp,
    /// 唯一联网搜索入口。
    Websearch,
    /// 唯一 Skills 总控。
    Skills,
    /// 模型供应商（可多例）。
    Provider,
    /// 单个 Agent 适配（可多例）。
    Agent,
    /// 请求/响应中间件（可多例）。
    Middleware,
    /// 只读账本与指标（可多例）。
    Observer,
}

impl Slot {
    /// 全部 8 类槽位。
    pub const ALL: [Slot; 8] = [
        Slot::Router,
        Slot::Mcp,
        Slot::Websearch,
        Slot::Skills,
        Slot::Provider,
        Slot::Agent,
        Slot::Middleware,
        Slot::Observer,
    ];

    /// 从线上形态的字符串解析（总线的 `bus-invoke(slot: string, ..)` 用）。
    pub fn parse(s: &str) -> Option<Slot> {
        Slot::ALL.into_iter().find(|slot| slot.as_str() == s)
    }

    /// 该槽位内置的基数约束。
    ///
    /// 这是**宿主规则**，不是插件可声明的：`router` 永远是独占，
    /// 插件若声明成 `multi` 属于清单伪报，必须拒绝（§6.3 的 `cardinality` 一致性）。
    pub const fn cardinality(self) -> Cardinality {
        match self {
            Slot::Router | Slot::Mcp | Slot::Websearch | Slot::Skills => Cardinality::Exclusive,
            Slot::Provider | Slot::Agent | Slot::Middleware | Slot::Observer => Cardinality::Multi,
        }
    }

    /// 该槽位是否运行在网关侧（`zenpied`）。
    ///
    /// `skills` 与 `agent` 跑在桌面端内嵌的 `zenpie-agent` 里（D5），
    /// 远端无头实例永远不该看到它们。
    pub const fn runs_in_gateway(self) -> bool {
        !matches!(self, Slot::Skills | Slot::Agent)
    }

    /// 线上形态的固定字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            Slot::Router => "router",
            Slot::Mcp => "mcp",
            Slot::Websearch => "websearch",
            Slot::Skills => "skills",
            Slot::Provider => "provider",
            Slot::Agent => "agent",
            Slot::Middleware => "middleware",
            Slot::Observer => "observer",
        }
    }
}

/// 槽位基数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cardinality {
    /// 全局严格只准激活 1 个。
    Exclusive,
    /// 可同时激活 0..N 个。
    Multi,
}
