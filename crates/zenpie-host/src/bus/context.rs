//! 总线调用上下文：调用链与超时预算（03-plugin-abi.md 的「槽位与跨插件调用」一节）第 3 条。

use std::time::Duration;

use tokio::time::Instant;

/// 默认最大跳数（03-plugin-abi.md 的「槽位与跨插件调用」一节）。
pub const DEFAULT_MAX_HOPS: usize = 8;

/// 一次总线调用的上下文。
///
/// 由宿主创建并逐跳传递：插件只能拿到宿主交给它的上下文，无法伪造调用链或延长预算。
/// 时间用 `tokio::time::Instant`，测试里可以用暂停的时钟精确验证超时。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallContext {
    chain: Vec<String>,
    deadline: Option<Instant>,
    proxy_override: Option<zenpie_x::proxy::ResolvedProxy>,
}

impl CallContext {
    /// 宿主自身发起的调用（例如网关收到外部 HTTP 请求后调用 `router`），不受 `use_slots` 约束。
    pub fn host() -> Self {
        Self::default()
    }

    /// 设置截止时间。已有截止时间时取更早的那个：下游只能缩短预算，不能延长。
    #[must_use]
    pub fn with_deadline(mut self, deadline: Instant) -> Self {
        self.deadline = Some(self.deadline.map_or(deadline, |d| d.min(deadline)));
        self
    }

    /// 以「从现在起的剩余预算」设置截止时间。
    #[must_use]
    pub fn with_budget(self, budget: Duration) -> Self {
        self.with_deadline(Instant::now() + budget)
    }

    /// 附带宿主侧解析好的出站代理覆写（仅宿主 `http-send` 使用，不暴露给插件）。
    #[must_use]
    pub fn with_proxy_override(mut self, proxy: zenpie_x::proxy::ResolvedProxy) -> Self {
        self.proxy_override = Some(proxy);
        self
    }

    /// 读取本次调用链附带的出站代理覆写。
    pub fn proxy_override(&self) -> Option<&zenpie_x::proxy::ResolvedProxy> {
        self.proxy_override.as_ref()
    }

    /// 当前调用方插件 id；宿主自身发起时为 `None`。
    pub fn caller(&self) -> Option<&str> {
        self.chain.last().map(String::as_str)
    }

    /// 从第一跳到当前插件的完整调用链。
    pub fn chain(&self) -> &[String] {
        &self.chain
    }

    /// 已经走过的跳数。
    pub fn hops(&self) -> usize {
        self.chain.len()
    }

    /// 截止时间。
    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    /// 剩余预算；已经超时返回零。
    pub fn remaining(&self) -> Option<Duration> {
        self.deadline
            .map(|d| d.saturating_duration_since(Instant::now()))
    }

    /// 进入下一跳：调用链追加目标插件，截止时间与代理覆写原样透传。
    pub(crate) fn enter(&self, plugin_id: &str) -> Self {
        let mut chain = self.chain.clone();
        chain.push(plugin_id.to_string());
        Self {
            chain,
            deadline: self.deadline,
            proxy_override: self.proxy_override.clone(),
        }
    }
}
