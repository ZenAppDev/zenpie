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
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime};

use zenpie_api::{RequestTrace, TraceHop};

use super::lock;

/// 环形缓冲容量。
pub(crate) const CAPACITY: usize = 500;

/// 单次查询最多返回的条数。
pub(crate) const MAX_LIMIT: usize = 500;

/// 内存环形缓冲。
#[derive(Default)]
pub(crate) struct TraceStore {
    items: Mutex<VecDeque<RequestTrace>>,
    on_push: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl std::fmt::Debug for TraceStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TraceStore").finish_non_exhaustive()
    }
}

/// 流式或非流式推理响应完成后回填到 [`RequestTrace`] 的增量遥测数据。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TraceTelemetry {
    pub(crate) total_ms: Option<u64>,
    pub(crate) ttft_ms: Option<u64>,
    pub(crate) input_tokens: Option<u64>,
    pub(crate) output_tokens: Option<u64>,
    pub(crate) cache_read_tokens: Option<u64>,
    pub(crate) cache_write_tokens: Option<u64>,
    pub(crate) served_model: Option<String>,
    pub(crate) reasoning_tokens: Option<u64>,
    pub(crate) reasoning_observed: bool,
    pub(crate) stop_reason: Option<String>,
    pub(crate) web_search_requests: Option<u32>,
    pub(crate) web_search_mode: Option<String>,
}

/// 跨请求聚合的 Token、Cache 命中与首字速度（TTFT）汇总指标。
#[allow(dead_code)]
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct TraceUsageSummary {
    pub(crate) inference_requests: usize,
    pub(crate) input_tokens: u64,
    pub(crate) output_tokens: u64,
    pub(crate) cache_read_tokens: u64,
    pub(crate) cache_write_tokens: u64,
    pub(crate) cache_hit_rate_pct: Option<f64>,
    pub(crate) avg_ttft_ms: Option<u64>,
    pub(crate) p50_ttft_ms: Option<u64>,
    pub(crate) avg_latency_ms: Option<u64>,
    pub(crate) output_tokens_per_sec: Option<f64>,
}

impl TraceStore {
    /// 注册新追踪记录回调（供网关向已连接的桌面端推送实时监控 SSE 事件）。
    pub(crate) fn set_on_push(&self, cb: Arc<dyn Fn() + Send + Sync>) {
        *lock(&self.on_push) = Some(cb);
    }

    pub(crate) fn push(&self, trace: RequestTrace) {
        {
            let mut items = lock(&self.items);
            if items.len() >= CAPACITY {
                items.pop_front();
            }
            items.push_back(trace);
        }
        self.fire_on_push();
    }

    /// 回填流式/非流式响应观测到的 TTFT、Token、Cache 与完整耗时，并触发实时监控 SSE 推送。
    pub(crate) fn update_telemetry(
        &self,
        request_id: &str,
        instance_id: &str,
        telemetry: TraceTelemetry,
    ) -> bool {
        let updated = {
            let mut items = lock(&self.items);
            if let Some(entry) = items
                .iter_mut()
                .rev()
                .find(|t| t.request_id == request_id && t.instance_id == instance_id)
            {
                if let Some(ms) = telemetry.total_ms {
                    entry.total_ms = entry.total_ms.max(ms);
                }
                if let Some(ttft) = telemetry.ttft_ms {
                    entry.ttft_ms = Some(ttft);
                }
                if let Some(v) = telemetry.input_tokens {
                    entry.input_tokens = Some(v);
                }
                if let Some(v) = telemetry.output_tokens {
                    entry.output_tokens = Some(v);
                }
                if let Some(v) = telemetry.cache_read_tokens {
                    entry.cache_read_tokens = Some(v);
                }
                if let Some(v) = telemetry.cache_write_tokens {
                    entry.cache_write_tokens = Some(v);
                }
                if let Some(m) = telemetry.served_model {
                    entry.served_model = Some(m);
                }
                if let Some(v) = telemetry.reasoning_tokens {
                    entry.reasoning_tokens = Some(v);
                }
                if telemetry.reasoning_observed {
                    entry.reasoning_observed = true;
                }
                if let Some(sr) = telemetry.stop_reason {
                    entry.stop_reason = Some(sr);
                }
                if let Some(ws) = telemetry.web_search_requests
                    && ws > 0
                {
                    entry.web_search_requests =
                        Some(entry.web_search_requests.map_or(ws, |prev| prev.max(ws)));
                }
                if let Some(mode) = telemetry.web_search_mode {
                    entry.web_search_mode = Some(mode);
                }
                true
            } else {
                false
            }
        };
        if updated {
            self.fire_on_push();
        }
        updated
    }

    fn fire_on_push(&self) {
        let cb = lock(&self.on_push).clone();
        if let Some(cb) = cb {
            cb();
        }
    }

    /// 聚合当前环形缓冲中推理请求的 Token、Cache 命中率、TTFT 与输出速率。
    #[allow(dead_code)]
    pub(crate) fn summarize_usage(&self) -> TraceUsageSummary {
        let items = lock(&self.items);
        summarize_traces(items.iter())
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

/// 计算一批追踪记录的 Token / Cache 命中率 / TTFT / 输出速率聚合摘要。
#[allow(dead_code)]
pub(crate) fn summarize_traces<'a>(
    traces: impl IntoIterator<Item = &'a RequestTrace>,
) -> TraceUsageSummary {
    let mut sum = TraceUsageSummary::default();
    let mut ttfts: Vec<u64> = Vec::new();
    let mut latency_sum: u64 = 0;
    let mut tps_tokens: u64 = 0;
    let mut tps_gen_ms: u64 = 0;

    for t in traces {
        if t.kind != "inference" {
            continue;
        }
        sum.inference_requests += 1;
        latency_sum = latency_sum.saturating_add(t.total_ms);
        if let Some(ttft) = t.ttft_ms {
            ttfts.push(ttft);
        }
        if let Some(inp) = t.input_tokens {
            sum.input_tokens = sum.input_tokens.saturating_add(inp);
        }
        if let Some(out) = t.output_tokens {
            sum.output_tokens = sum.output_tokens.saturating_add(out);
            let gen_ms = match t.ttft_ms {
                Some(ttft) if t.total_ms > ttft => t.total_ms - ttft,
                _ => t.total_ms,
            };
            if out > 0 && gen_ms > 0 {
                tps_tokens = tps_tokens.saturating_add(out);
                tps_gen_ms = tps_gen_ms.saturating_add(gen_ms);
            }
        }
        if let Some(cr) = t.cache_read_tokens {
            sum.cache_read_tokens = sum.cache_read_tokens.saturating_add(cr);
        }
        if let Some(cw) = t.cache_write_tokens {
            sum.cache_write_tokens = sum.cache_write_tokens.saturating_add(cw);
        }
    }

    if sum.input_tokens > 0 {
        sum.cache_hit_rate_pct = Some(
            ((sum.cache_read_tokens as f64 / sum.input_tokens as f64) * 100.0).clamp(0.0, 100.0),
        );
    }
    if !ttfts.is_empty() {
        ttfts.sort_unstable();
        let total_ttft: u64 = ttfts.iter().copied().sum();
        sum.avg_ttft_ms = Some(total_ttft / ttfts.len() as u64);
        let mid = ttfts.len() / 2;
        sum.p50_ttft_ms = Some(if ttfts.len() % 2 == 1 {
            ttfts[mid]
        } else {
            (ttfts[mid - 1] + ttfts[mid]) / 2
        });
    }
    if sum.inference_requests > 0 {
        sum.avg_latency_ms = Some(latency_sum / sum.inference_requests as u64);
    }
    if tps_tokens > 0 && tps_gen_ms > 0 {
        sum.output_tokens_per_sec = Some(tps_tokens as f64 / (tps_gen_ms as f64 / 1000.0));
    }
    sum
}

/// 构造中的一条追踪（请求处理过程中逐步填充）。
#[derive(Debug)]
pub(crate) struct TraceBuilder {
    pub(crate) trace: RequestTrace,
    started: Instant,
}

impl TraceBuilder {
    pub(crate) fn new(instance_id: &str, kind: &str) -> Self {
        Self::new_at(instance_id, kind, unix_ms())
    }

    pub(crate) fn new_at(instance_id: &str, kind: &str, started_at_ms: u64) -> Self {
        Self {
            trace: RequestTrace {
                request_id: String::new(),
                instance_id: instance_id.to_string(),
                started_at_ms,
                kind: kind.to_string(),
                ..RequestTrace::default()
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

    #[test]
    fn update_telemetry_backfills_tokens_cache_ttft_and_triggers_callback() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let store = TraceStore::default();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_cb = Arc::clone(&hits);
        store.set_on_push(Arc::new(move || {
            hits_cb.fetch_add(1, Ordering::Relaxed);
        }));

        let mut b = TraceBuilder::new("inst_a", "inference");
        b.trace.request_id = "req_tel_1".into();
        b.trace.model = Some("claude-sonnet-4".into());
        store.push(b.finish(200, None));
        assert_eq!(hits.load(Ordering::Relaxed), 1);

        assert!(store.update_telemetry(
            "req_tel_1",
            "inst_a",
            TraceTelemetry {
                total_ms: Some(2_400),
                ttft_ms: Some(400),
                input_tokens: Some(1_000),
                output_tokens: Some(200),
                cache_read_tokens: Some(750),
                cache_write_tokens: Some(100),
                served_model: Some("claude-sonnet-4-20260201".into()),
                reasoning_tokens: Some(80),
                reasoning_observed: true,
                stop_reason: Some("end_turn".into()),
                web_search_requests: Some(2),
                web_search_mode: Some("emulated".into()),
            },
        ));
        assert_eq!(hits.load(Ordering::Relaxed), 2);

        let latest = store.query(Some("req_tel_1"), 1);
        assert_eq!(latest.len(), 1);
        assert_eq!(latest[0].total_ms, 2_400);
        assert_eq!(latest[0].ttft_ms, Some(400));
        assert_eq!(latest[0].input_tokens, Some(1_000));
        assert_eq!(latest[0].output_tokens, Some(200));
        assert_eq!(latest[0].cache_read_tokens, Some(750));
        assert_eq!(latest[0].cache_write_tokens, Some(100));
        assert_eq!(
            latest[0].served_model.as_deref(),
            Some("claude-sonnet-4-20260201")
        );
        assert_eq!(latest[0].reasoning_tokens, Some(80));
        assert!(latest[0].reasoning_observed);
        assert_eq!(latest[0].stop_reason.as_deref(), Some("end_turn"));
        assert_eq!(latest[0].web_search_requests, Some(2));
        assert_eq!(latest[0].web_search_mode.as_deref(), Some("emulated"));

        let summary = store.summarize_usage();
        assert_eq!(summary.inference_requests, 1);
        assert_eq!(summary.input_tokens, 1_000);
        assert_eq!(summary.output_tokens, 200);
        assert_eq!(summary.cache_read_tokens, 750);
        assert_eq!(summary.cache_write_tokens, 100);
        assert_eq!(summary.cache_hit_rate_pct, Some(75.0));
        assert_eq!(summary.avg_ttft_ms, Some(400));
        assert_eq!(summary.p50_ttft_ms, Some(400));
        // 200 tokens / (2400 - 400)ms = 100 tok/s
        assert!((summary.output_tokens_per_sec.expect("tps") - 100.0).abs() < 1e-6);
    }
}
