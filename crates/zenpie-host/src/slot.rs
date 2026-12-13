//! 9 类槽位与基数约束（01-architecture.md 的「槽位：核心组件与扩展插件」一节、12-protocol-translation.md）。
//!
//! 联网搜索、生图/生视频等工具以 `tools` 多例插件实现，经网关反射为标准 `/mcp` 工具（07-mcp-hub.md 的「宿主与 mcp-hub 插件的分工」一节）。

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
    /// 唯一 Skills 总控。
    Skills,
    /// 唯一 M×N 协议转换总控（12-protocol-translation.md、ADR-0010）。
    Protocol,
    /// 模型供应商（可多例）。
    Provider,
    /// 单个 Agent 适配（可多例）。
    Agent,
    /// 请求/响应中间件（可多例）。
    Middleware,
    /// 只读账本与指标（可多例）。
    Observer,
    /// 独立工具插件（联网搜索、生图生视频、维护工具等，可多例，经宿主反射为标准 MCP 工具）。
    Tools,
}

impl Slot {
    /// 全部 9 类槽位。
    pub const ALL: [Slot; 9] = [
        Slot::Router,
        Slot::Mcp,
        Slot::Skills,
        Slot::Protocol,
        Slot::Provider,
        Slot::Agent,
        Slot::Middleware,
        Slot::Observer,
        Slot::Tools,
    ];

    /// 从线上形态的字符串解析（总线的 `bus-invoke(slot: string, ..)` 用）。
    pub fn parse(s: &str) -> Option<Slot> {
        Slot::ALL.into_iter().find(|slot| slot.as_str() == s)
    }

    /// 该槽位内置的基数约束。
    ///
    /// 这是**宿主规则**，不是插件可声明的：`router` 永远是独占，
    /// 插件若声明成 `multi` 属于清单伪报，必须拒绝（清单 `cardinality` 一致性，规则在 `manifest.rs`）。
    pub const fn cardinality(self) -> Cardinality {
        match self {
            Slot::Router | Slot::Mcp | Slot::Skills | Slot::Protocol => Cardinality::Exclusive,
            Slot::Provider | Slot::Agent | Slot::Middleware | Slot::Observer | Slot::Tools => {
                Cardinality::Multi
            }
        }
    }

    /// 该槽位是否运行在网关侧（`zenpie serve`）。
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
            Slot::Skills => "skills",
            Slot::Protocol => "protocol",
            Slot::Provider => "provider",
            Slot::Agent => "agent",
            Slot::Middleware => "middleware",
            Slot::Observer => "observer",
            Slot::Tools => "tools",
        }
    }

    /// 该槽位在冻结 WIT 契约中对应的主导出接口名（来自 `zenpie-abi` 单源表）。
    pub fn wit_interface(self) -> &'static str {
        zenpie_abi::core::slot_interface(self.as_str())
            .map(|iface| iface.name)
            .unwrap_or_else(|| self.as_str())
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
