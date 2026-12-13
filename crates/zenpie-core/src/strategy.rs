//! 三种内置调度策略（03-plugin-abi.md 的「槽位与跨插件调用」一节）。

use serde::{Deserialize, Serialize};

/// 调度策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Strategy {
    /// 在健康 Key 集合内按权重随机抽取。
    Random,
    /// 原子游标轮询，支持单 Key 整数权重。
    #[default]
    RoundRobin,
    /// 严格按优先级挑首个健康 Key，故障时顺延。
    Failover,
}

impl Strategy {
    /// 线上形态的固定字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            Strategy::Random => "random",
            Strategy::RoundRobin => "round_robin",
            Strategy::Failover => "failover",
        }
    }
}

/// 一次调用后回给池子的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Report {
    /// 成功，Key 保持健康。
    Success,
    /// 触发冷却（`429` / 额度耗尽 / `5xx` / 超时），带上游给的 `Retry-After`。
    Cooling {
        /// 上游建议的冷却时长；`None` 时按指数退避。
        retry_after: Option<std::time::Duration>,
    },
    /// 凭证失效（`401` / `403`），立即摘除。
    InvalidCredential,
}
