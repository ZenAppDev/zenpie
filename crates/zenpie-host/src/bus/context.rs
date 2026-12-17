use std::time::Duration;

use tokio::time::Instant;

pub const DEFAULT_MAX_HOPS: usize = 8;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallContext {
    chain: Vec<String>,
    deadline: Option<Instant>,
    proxy_override: Option<zenpie_x::proxy::ResolvedProxy>,
}

impl CallContext {
    pub fn host() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn with_deadline(mut self, deadline: Instant) -> Self {
        self.deadline = Some(self.deadline.map_or(deadline, |d| d.min(deadline)));
        self
    }

    #[must_use]
    pub fn with_budget(self, budget: Duration) -> Self {
        self.with_deadline(Instant::now() + budget)
    }

    #[must_use]
    pub fn with_proxy_override(mut self, proxy: zenpie_x::proxy::ResolvedProxy) -> Self {
        self.proxy_override = Some(proxy);
        self
    }

    pub fn proxy_override(&self) -> Option<&zenpie_x::proxy::ResolvedProxy> {
        self.proxy_override.as_ref()
    }

    pub fn caller(&self) -> Option<&str> {
        self.chain.last().map(String::as_str)
    }

    pub fn chain(&self) -> &[String] {
        &self.chain
    }

    pub fn hops(&self) -> usize {
        self.chain.len()
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }

    pub fn remaining(&self) -> Option<Duration> {
        self.deadline
            .map(|d| d.saturating_duration_since(Instant::now()))
    }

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
