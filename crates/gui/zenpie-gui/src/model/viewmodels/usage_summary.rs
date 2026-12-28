use crate::model::federation::TraceRow;
use crate::model::format::effective_gen_ms;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UsageTelemetrySummary {
    pub total_requests: usize,
    pub today_requests: usize,
    pub inference_requests: usize,
    pub tool_call_inference_requests: usize,
    pub mcp_requests: usize,
    pub error_requests: usize,
    pub has_token_data: bool,
    pub has_cache_data: bool,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_write_1h_tokens: u64,
    pub cache_hit_rate_pct: Option<f64>,
    pub avg_ttft_ms: Option<u64>,
    pub avg_thinking_ms: Option<u64>,
    pub p50_ttft_ms: Option<u64>,
    pub avg_latency_ms: Option<u64>,
    pub p95_latency_ms: Option<u64>,
    pub output_tokens_per_sec: Option<f64>,
    pub billed_cost_usd: f64,
    pub list_cost_usd: f64,
    pub cache_saved_usd: f64,
    pub unpriced_requests: u64,
}

impl UsageTelemetrySummary {
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    pub fn from_plugin_summary(s: &zenpie_api::UsageSummaryDto) -> Self {
        let billed = if s.billed_cost_usd > 0.0 || s.list_cost_usd > 0.0 {
            s.billed_cost_usd
        } else {
            s.estimated_cost_usd
        };
        let list = if s.list_cost_usd > 0.0 {
            s.list_cost_usd
        } else {
            billed
        };
        Self {
            total_requests: s.requests as usize,
            today_requests: s.today_requests as usize,
            inference_requests: s.inference_requests as usize,
            tool_call_inference_requests: s.tool_call_requests as usize,
            mcp_requests: s.mcp_requests as usize,
            error_requests: s.error_requests as usize,
            has_token_data: s.has_token_data,
            has_cache_data: s.has_cache_data,
            input_tokens: s.input_tokens,
            output_tokens: s.output_tokens,
            reasoning_tokens: s.reasoning_tokens,
            cache_read_tokens: s.cache_read_tokens,
            cache_write_tokens: s.cache_write_tokens,
            cache_write_1h_tokens: s.cache_write_1h_tokens,
            cache_hit_rate_pct: s
                .cache_hit_rate_pct
                .or_else(|| s.cache_hit_ratio.map(|r| (r * 100.0).clamp(0.0, 100.0))),
            avg_ttft_ms: s.avg_ttft_ms,
            avg_thinking_ms: s.avg_thinking_ms,
            p50_ttft_ms: s.p50_ttft_ms,
            avg_latency_ms: s.avg_latency_ms,
            p95_latency_ms: s.p95_latency_ms,
            output_tokens_per_sec: s.avg_tokens_per_sec.or(s.output_tps),
            billed_cost_usd: billed,
            list_cost_usd: list,
            cache_saved_usd: s.cache_saved_usd,
            unpriced_requests: s.unpriced_requests,
        }
    }

    pub fn from_traces(traces: &[TraceRow]) -> Self {
        Self::from_traces_at(traces, zenpie_x::now_unix_secs())
    }

    pub fn from_traces_at(traces: &[TraceRow], now_unix_secs: u64) -> Self {
        let day_start_ms =
            zenpie_x::local_time::local_day_start_unix_secs(now_unix_secs).saturating_mul(1_000);
        let mut s = Self {
            total_requests: traces.len(),
            ..Default::default()
        };
        let (mut ttfts, mut thinking_ttfts) = (Vec::new(), Vec::new());
        let (mut latency_sum, mut tps_tokens, mut tps_gen_ms, mut eff_in_sum) =
            (0u64, 0u64, 0u64, 0u64);

        for t in traces {
            s.today_requests +=
                usize::from(t.started_at_ms == 0 || t.started_at_ms >= day_start_ms);
            s.error_requests +=
                usize::from(t.status != 499 && (t.status >= 400 || t.error_summary.is_some()));
            if let Some(inp) = t.input_tokens {
                s.has_token_data = true;
                s.input_tokens = s.input_tokens.saturating_add(inp);
            }
            if let Some(out) = t.output_tokens {
                s.has_token_data = true;
                s.output_tokens = s.output_tokens.saturating_add(out);
            }
            if t.kind == "mcp" {
                s.mcp_requests += 1;
                continue;
            }

            s.inference_requests += 1;
            s.billed_cost_usd += t.billed_cost_micros as f64 / 1_000_000.0;
            s.list_cost_usd += t.list_cost_micros as f64 / 1_000_000.0;
            s.unpriced_requests += u64::from(t.cost_unpriced);
            s.tool_call_inference_requests += usize::from(
                !t.tool_calls.is_empty()
                    || matches!(t.stop_reason.as_deref(), Some("tool_use" | "tool_calls")),
            );
            latency_sum = latency_sum.saturating_add(t.total_ms);
            if let Some(ttft) = t.ttft_ms {
                ttfts.push(ttft);
                if (t.reasoning_tokens.unwrap_or(0) > 0 || t.reasoning_observed)
                    && let Some(ft) = t.first_text_ms
                    && ft > ttft
                {
                    thinking_ttfts.push(ft - ttft);
                }
            }
            if let Some(out) = t.output_tokens {
                let gen_ms = effective_gen_ms(t.ttft_ms, t.total_ms, out);
                if out > 0 && gen_ms > 0 {
                    tps_tokens = tps_tokens.saturating_add(out);
                    tps_gen_ms = tps_gen_ms.saturating_add(gen_ms);
                }
            }
            s.reasoning_tokens = s
                .reasoning_tokens
                .saturating_add(t.reasoning_tokens.unwrap_or(0));
            if let Some(cr) = t.cache_read_tokens {
                s.has_cache_data = true;
                s.cache_read_tokens = s.cache_read_tokens.saturating_add(cr);
            }
            if let Some(cw) = t.cache_write_tokens {
                s.has_cache_data = true;
                s.cache_write_tokens = s.cache_write_tokens.saturating_add(cw);
            }
            if let Some(cw1h) = t.cache_write_1h_tokens {
                s.has_cache_data = true;
                s.cache_write_1h_tokens = s.cache_write_1h_tokens.saturating_add(cw1h);
            }
            if t.input_tokens.is_some()
                || t.cache_read_tokens.is_some()
                || t.cache_write_tokens.is_some()
                || t.cache_write_1h_tokens.is_some()
            {
                eff_in_sum = eff_in_sum.saturating_add(normalized_trace_input_tokens(t));
            }
        }
        if s.has_cache_data && eff_in_sum > 0 {
            s.cache_hit_rate_pct =
                Some(((s.cache_read_tokens as f64 / eff_in_sum as f64) * 100.0).clamp(0.0, 100.0));
        }
        if !ttfts.is_empty() {
            ttfts.sort_unstable();
            let mid = ttfts.len() / 2;
            s.avg_ttft_ms = Some(ttfts.iter().sum::<u64>() / ttfts.len() as u64);
            s.p50_ttft_ms = Some(if ttfts.len() % 2 == 1 {
                ttfts[mid]
            } else {
                (ttfts[mid - 1] + ttfts[mid]) / 2
            });
        }
        s.billed_cost_usd = (s.billed_cost_usd * 1_000_000.0).round() / 1_000_000.0;
        s.list_cost_usd =
            (s.list_cost_usd.max(s.billed_cost_usd) * 1_000_000.0).round() / 1_000_000.0;
        if !thinking_ttfts.is_empty() {
            s.avg_thinking_ms =
                Some(thinking_ttfts.iter().sum::<u64>() / thinking_ttfts.len() as u64);
        }
        if s.inference_requests > 0 {
            s.avg_latency_ms = Some(latency_sum / s.inference_requests as u64);
        }
        if tps_tokens > 0 && tps_gen_ms > 0 {
            s.output_tokens_per_sec = Some(tps_tokens as f64 / (tps_gen_ms as f64 / 1000.0));
        }
        s
    }
}

pub fn normalized_trace_input_tokens(t: &TraceRow) -> u64 {
    let inp = t.input_tokens.unwrap_or(0);
    let cache_sum = t
        .cache_read_tokens
        .unwrap_or(0)
        .saturating_add(t.cache_write_tokens.unwrap_or(0))
        .saturating_add(t.cache_write_1h_tokens.unwrap_or(0));
    if inp < cache_sum {
        inp.saturating_add(cache_sum)
    } else {
        inp
    }
}
