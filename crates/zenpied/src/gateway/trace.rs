//! 跨节点请求追踪（08-multi-instance-federation.md §6.2「用量与日志」联邦视图）。
//!
//! 每次推理请求与 MCP 工具调用在本节点留下一条 [`RequestTrace`]：调用方、请求的模型/工具、
//! 依次尝试的每一跳（本机 provider / 单跳 Peer / 本机 MCP）及其状态与耗时。跨节点转发时两端共用
//! `X-Zenpie-Request-Id`，对端记录的 `via` 带入口节点 `instance_id`，桌面端据此把多台节点的记录
//! 串成完整调用链并展示每跳延迟。
//!
//! 只保留内存环形缓冲（最近 [`CAPACITY`] 条），不落盘、不含任何凭据；
//! JSONL 持久化随 11-persistence-and-caching.md §3.3 统一日志管线落地。

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Instant, SystemTime};

use zenpie_api::{RequestTrace, TraceHop};

use super::lock;

/// 环形缓冲容量。
pub(crate) const CAPACITY: usize = 500;

/// 单次查询最多返回的条数。
pub(crate) const MAX_LIMIT: usize = 500;

/// 内存环形缓冲。
#[derive(Debug, Default)]
pub(crate) struct TraceStore {
    items: Mutex<VecDeque<RequestTrace>>,
}

impl TraceStore {
    pub(crate) fn push(&self, trace: RequestTrace) {
        let mut items = lock(&self.items);
        if items.len() >= CAPACITY {
            items.pop_front();
        }
        items.push_back(trace);
    }

    /// 最新在前；`request_id` 给定时只返回该 ID 的记录。
    pub(crate) fn query(&self, request_id: Option<&str>, limit: usize) -> Vec<RequestTrace> {
        let limit = limit.clamp(1, MAX_LIMIT);
        lock(&self.items)
            .iter()
            .rev()
            .filter(|t| request_id.is_none_or(|id| t.request_id == id))
            .take(limit)
            .cloned()
            .collect()
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// 构造中的一条追踪（请求处理过程中逐步填充）。
#[derive(Debug)]
pub(crate) struct TraceBuilder {
    pub(crate) trace: RequestTrace,
    started: Instant,
}

impl TraceBuilder {
    pub(crate) fn new(instance_id: &str, kind: &str) -> Self {
        Self {
            trace: RequestTrace {
                request_id: String::new(),
                instance_id: instance_id.to_string(),
                started_at_ms: unix_ms(),
                kind: kind.to_string(),
                agent: None,
                key_id: None,
                model: None,
                protocol: None,
                via: Vec::new(),
                status: 0,
                total_ms: 0,
                cross_zone_fallback: false,
                hops: Vec::new(),
            },
            started: Instant::now(),
        }
    }

    pub(crate) fn hop(&mut self, hop: TraceHop) {
        self.trace.hops.push(hop);
    }

    /// 收尾：填入最终状态与耗时；若此前没拿到请求 ID（如鉴权失败）则用响应头里的。
    pub(crate) fn finish(mut self, status: u16, request_id: Option<&str>) -> RequestTrace {
        self.trace.status = status;
        self.trace.total_ms = self.started.elapsed().as_millis() as u64;
        if self.trace.request_id.is_empty()
            && let Some(id) = request_id
        {
            self.trace.request_id = id.to_string();
        }
        self.trace
    }
}

/// 一跳的便捷构造。
pub(crate) fn hop(target: &str, outcome: &str) -> TraceHop {
    TraceHop {
        target: target.to_string(),
        plugin: None,
        provider: None,
        peer_id: None,
        model: None,
        status: None,
        latency_ms: 0,
        outcome: outcome.to_string(),
        detail: None,
        upstream_protocol: None,
        translated: false,
        translation_warnings: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_keeps_latest_and_filters_by_request_id() {
        let store = TraceStore::default();
        for i in 0..(CAPACITY + 3) {
            let mut b = TraceBuilder::new("inst_a", "inference");
            b.trace.request_id = format!("req_{}", i % 7);
            store.push(b.finish(200, None));
        }
        assert_eq!(store.query(None, 10_000).len(), CAPACITY);
        let latest = store.query(None, 1);
        assert_eq!(latest[0].request_id, format!("req_{}", (CAPACITY + 2) % 7));
        assert!(
            store
                .query(Some("req_3"), 50)
                .iter()
                .all(|t| t.request_id == "req_3")
        );
        let b = TraceBuilder::new("inst_a", "mcp");
        assert_eq!(b.finish(401, Some("req_x")).request_id, "req_x");
    }
}
