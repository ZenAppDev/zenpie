use crate::federation::TraceRow;
use std::collections::BTreeSet;
use zenpie_api::{
    PoolStatus, ProviderQuotaEntry, ProviderQuotaResponse, ProviderQuotaSnapshot,
    ProviderQuotaStatus, ProviderQuotaWindow,
};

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
            ..Self::default()
        };
        let mut ttfts: Vec<u64> = Vec::new();
        let mut thinking_ttfts: Vec<u64> = Vec::new();
        let mut latency_sum: u64 = 0;
        let mut tps_tokens: u64 = 0;
        let mut tps_gen_ms: u64 = 0;
        let mut effective_input_sum: u64 = 0;

        for t in traces {
            if t.started_at_ms == 0 || t.started_at_ms >= day_start_ms {
                s.today_requests += 1;
            }
            if t.status >= 400 || t.error_summary.is_some() {
                s.error_requests += 1;
            }
            if t.kind == "mcp" {
                s.mcp_requests += 1;
                if let Some(inp) = t.input_tokens {
                    s.has_token_data = true;
                    s.input_tokens = s.input_tokens.saturating_add(inp);
                }
                if let Some(out) = t.output_tokens {
                    s.has_token_data = true;
                    s.output_tokens = s.output_tokens.saturating_add(out);
                }
                continue;
            }
            s.inference_requests += 1;
            s.billed_cost_usd += t.billed_cost_micros as f64 / 1_000_000.0;
            s.list_cost_usd += t.list_cost_micros as f64 / 1_000_000.0;
            if t.cost_unpriced {
                s.unpriced_requests = s.unpriced_requests.saturating_add(1);
            }
            if !t.tool_calls.is_empty()
                || matches!(t.stop_reason.as_deref(), Some("tool_use" | "tool_calls"))
            {
                s.tool_call_inference_requests += 1;
            }
            latency_sum = latency_sum.saturating_add(t.total_ms);
            if let Some(ttft) = t.ttft_ms {
                ttfts.push(ttft);
                if (t.reasoning_tokens.unwrap_or(0) > 0 || t.reasoning_observed)
                    && let Some(first_text) = t.first_text_ms
                    && first_text > ttft
                {
                    thinking_ttfts.push(first_text - ttft);
                }
            }
            if let Some(inp) = t.input_tokens {
                s.has_token_data = true;
                s.input_tokens = s.input_tokens.saturating_add(inp);
            }
            if let Some(out) = t.output_tokens {
                s.has_token_data = true;
                s.output_tokens = s.output_tokens.saturating_add(out);
                let gen_ms = effective_gen_ms(t.ttft_ms, t.total_ms, out);
                if out > 0 && gen_ms > 0 {
                    tps_tokens = tps_tokens.saturating_add(out);
                    tps_gen_ms = tps_gen_ms.saturating_add(gen_ms);
                }
            }
            if let Some(reason) = t.reasoning_tokens {
                s.reasoning_tokens = s.reasoning_tokens.saturating_add(reason);
            }
            if let Some(cr) = t.cache_read_tokens {
                s.has_cache_data = true;
                s.cache_read_tokens = s.cache_read_tokens.saturating_add(cr);
            }
            if let Some(cw) = t.cache_write_tokens {
                s.has_cache_data = true;
                s.cache_write_tokens = s.cache_write_tokens.saturating_add(cw);
            }
            if t.input_tokens.is_some()
                || t.cache_read_tokens.is_some()
                || t.cache_write_tokens.is_some()
            {
                effective_input_sum =
                    effective_input_sum.saturating_add(normalized_trace_input_tokens(t));
            }
        }

        if s.has_cache_data && effective_input_sum > 0 {
            s.cache_hit_rate_pct = Some(
                ((s.cache_read_tokens as f64 / effective_input_sum as f64) * 100.0)
                    .clamp(0.0, 100.0),
            );
        }
        if !ttfts.is_empty() {
            ttfts.sort_unstable();
            let sum_ttft: u64 = ttfts.iter().copied().sum();
            s.avg_ttft_ms = Some(sum_ttft / ttfts.len() as u64);
            let mid = ttfts.len() / 2;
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
            let sum: u64 = thinking_ttfts.iter().copied().sum();
            s.avg_thinking_ms = Some(sum / thinking_ttfts.len() as u64);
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
    let cr = t.cache_read_tokens.unwrap_or(0);
    let cw = t.cache_write_tokens.unwrap_or(0);
    let cache_sum = cr.saturating_add(cw);
    if inp < cache_sum {
        inp.saturating_add(cache_sum)
    } else {
        inp
    }
}

pub const MIN_DECODE_MS: u64 = 100;

pub const SUSPICIOUS_COLLAPSED_TPS: f64 = 2_000.0;

pub fn effective_gen_ms(ttft_ms: Option<u64>, total_ms: u64, output_tokens: u64) -> u64 {
    if total_ms == 0 || output_tokens <= 1 {
        return total_ms;
    }
    match ttft_ms {
        Some(ttft) if total_ms > ttft => {
            let decode_ms = total_ms - ttft;
            if decode_ms < MIN_DECODE_MS {
                return total_ms;
            }
            let decode_tps = output_tokens as f64 / (decode_ms as f64 / 1000.0);
            if decode_tps > SUSPICIOUS_COLLAPSED_TPS
                && ttft.saturating_mul(4) >= total_ms.saturating_mul(3)
            {
                return total_ms;
            }
            decode_ms
        }
        _ => total_ms,
    }
}

pub use desktop_model::format::{format_duration_ms, format_token_count};
pub use zenpie_x::local_time::split_iso8601_time_and_offset;

pub fn parse_iso8601_unix_secs(raw: &str) -> Option<u64> {
    zenpie_x::local_time::parse_iso8601_unix_secs(raw, false)
}

pub fn format_timestamp_hms(ms: u64) -> Option<String> {
    if ms == 0 {
        return None;
    }
    let (_, _, _, h, m, s, _) = zenpie_x::local_time::civil_local_from_unix_secs(ms / 1_000);
    Some(format!("{h:02}:{m:02}:{s:02}"))
}

pub fn format_timestamp_full(ms: u64) -> Option<String> {
    if ms == 0 {
        return None;
    }
    let (y, mo, d, h, m, s, offset_secs) =
        zenpie_x::local_time::civil_local_from_unix_secs(ms / 1_000);
    let sign = if offset_secs >= 0 { '+' } else { '-' };
    let abs_off = offset_secs.unsigned_abs();
    let off_h = abs_off / 3_600;
    let off_m = (abs_off % 3_600) / 60;
    Some(format!(
        "{y:04}-{mo:02}-{d:02} {h:02}:{m:02}:{s:02} (UTC{sign}{off_h:02}:{off_m:02})"
    ))
}

pub fn format_request_usd(amount: f64) -> String {
    if amount.is_finite() && amount.abs() >= 0.0001 && amount.abs() < 1.0 {
        let sign = if amount < 0.0 { "-" } else { "" };
        return format!("{sign}${:.4}", amount.abs());
    }
    format_usd(amount)
}

pub fn format_usd(amount: f64) -> String {
    if !amount.is_finite() || amount.abs() < 1e-9 {
        return "$0.00".into();
    }
    let sign = if amount < 0.0 { "-" } else { "" };
    let abs = amount.abs();
    if abs < 0.0001 {
        format!("{sign}${abs:.6}")
    } else if abs < 0.01 {
        format!("{sign}${abs:.4}")
    } else if abs < 100.0 {
        format!("{sign}${abs:.2}")
    } else {
        format!("{sign}${abs:.1}")
    }
}

pub fn format_purpose_label(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().replace('-', "_").as_str() {
        "chat" | "main" => "主对话".into(),
        "tool_use" | "tool" | "tools" => "工具调用".into(),
        "subagent" | "sub_agent" => "子代理".into(),
        "compaction" | "compact" => "上下文压缩".into(),
        "web_search" | "search" => "联网搜索".into(),
        "agent_summary" | "summary" => "进展摘要".into(),
        "title_gen" | "title" => "标题生成".into(),
        "suggestion" | "autocomplete" => "输入建议".into(),
        "auto_check" | "auto_mode" => "自动检查".into(),
        "mcp_tool" | "mcp" => "MCP 工具".into(),
        "media_gen" | "media" => "媒体生成".into(),
        "embedding" | "embeddings" => "向量嵌入".into(),
        "rerank" | "reranking" => "结果重排".into(),
        "other" | "" => "其他".into(),
        other => other.to_string(),
    }
}

pub fn format_billing_mode_label(raw: &str) -> &'static str {
    match zenpie_api::BillingMode::parse(raw) {
        Some(zenpie_api::BillingMode::Subscription) => "订阅",
        Some(zenpie_api::BillingMode::Free) => "免费",
        Some(zenpie_api::BillingMode::Local) => "本地",
        _ => "按量 PAYG",
    }
}

pub fn format_context_part_label(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "system" => "系统提示词".into(),
        "tools" => "工具定义".into(),
        "skills" => "技能说明".into(),
        "memory" => "记忆与规则".into(),
        "files" => "文件内容".into(),
        "results" | "tool_results" | "tool_result" => "工具返回".into(),
        "chat" => "对话消息".into(),
        "upstream" => "上游 / 其他".into(),
        "attachments" | "images" => "附件与图片".into(),
        "thinking" | "reasoning" => "思考过程".into(),
        other => other.to_string(),
    }
}

pub fn format_time_bucket_label(bucket_start_ms: u64, bucket_secs: u64) -> String {
    if bucket_start_ms == 0 {
        return "—".into();
    }
    let (_, mo, d, h, _, _, _) =
        zenpie_x::local_time::civil_local_from_unix_secs(bucket_start_ms / 1_000);
    if bucket_secs >= 86_400 {
        format!("{mo:02}-{d:02}")
    } else {
        format!("{h:02}:00")
    }
}

pub fn format_unix_secs_short(secs: u64) -> String {
    if secs == 0 {
        return "—".into();
    }
    let (_, mo, d, h, m, _, _) = zenpie_x::local_time::civil_local_from_unix_secs(secs);
    format!("{mo:02}-{d:02} {h:02}:{m:02}")
}

pub fn visible_quota_entries(resp: &ProviderQuotaResponse) -> Vec<&ProviderQuotaEntry> {
    resp.entries
        .iter()
        .filter(|e| {
            !matches!(
                e.status,
                ProviderQuotaStatus::Unsupported | ProviderQuotaStatus::Unconfigured
            )
        })
        .collect()
}

pub fn actionable_unconfigured_quotas<'a>(
    resp: &'a ProviderQuotaResponse,
    keypools: &[PoolStatus],
) -> Vec<&'a ProviderQuotaEntry> {
    let mut seen_pools: BTreeSet<(&str, &str)> = BTreeSet::new();
    let mut out = Vec::new();
    for e in &resp.entries {
        if !matches!(e.status, ProviderQuotaStatus::Unconfigured) {
            continue;
        }
        let dedicated_pool = e
            .quota_pool
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty());
        let has_dedicated_pool = dedicated_pool.is_some();
        let plugin_already_configured = keypools
            .iter()
            .any(|pool| pool.plugin == e.plugin_id && !pool.keys.is_empty());
        if !(has_dedicated_pool || plugin_already_configured) {
            continue;
        }
        if let Some(pool) = dedicated_pool
            && !seen_pools.insert((e.plugin_id.as_str(), pool))
        {
            continue;
        }
        out.push(e);
    }
    out
}

pub fn quota_window_ratio(win: &ProviderQuotaWindow) -> Option<f32> {
    if let Some(pct) = win.usage_percent
        && pct.is_finite()
    {
        return Some((pct / 100.0).clamp(0.0, 1.0) as f32);
    }
    if let (Some(used), Some(limit)) = (win.used, win.limit)
        && used.is_finite()
        && limit.is_finite()
        && limit > 0.0
    {
        return Some((used / limit).clamp(0.0, 1.0) as f32);
    }
    None
}

pub fn primary_quota_max_ratio(snap: &ProviderQuotaSnapshot) -> f32 {
    snap.windows
        .iter()
        .filter(|w| !w.aside)
        .filter_map(quota_window_ratio)
        .fold(0.0_f32, f32::max)
}

pub fn format_quota_number(v: f64) -> String {
    if !v.is_finite() {
        return "-".into();
    }
    if (v - v.round()).abs() < 1e-6 {
        return format!("{}", v.round() as i64);
    }
    let abs = v.abs();
    let s = if abs >= 100.0 {
        format!("{v:.1}")
    } else if abs >= 1.0 {
        format!("{v:.2}")
    } else {
        format!("{v:.4}")
    };
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

pub fn format_quota_money(amount: f64, currency: Option<&str>) -> String {
    let cur = currency.unwrap_or("").trim();
    if cur.eq_ignore_ascii_case("usd") || cur == "$" {
        let sign = if amount < 0.0 { "-" } else { "" };
        format!("{sign}${:.4}", amount.abs())
    } else if cur.eq_ignore_ascii_case("cny") || cur.eq_ignore_ascii_case("rmb") || cur == "¥" {
        let sign = if amount < 0.0 { "-" } else { "" };
        format!("{sign}¥{:.2}", amount.abs())
    } else if !cur.is_empty() {
        format!("{} {}", format_quota_number(amount), cur.to_uppercase())
    } else {
        format_quota_number(amount)
    }
}

pub fn format_quota_balance(snap: &ProviderQuotaSnapshot) -> Option<String> {
    if let Some(display) = snap
        .display
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(display.to_string());
    }
    snap.balance
        .map(|b| format_quota_money(b, snap.currency.as_deref().or(snap.unit.as_deref())))
}

pub fn format_quota_window_detail(win: &ProviderQuotaWindow, unit: Option<&str>) -> String {
    let unit_suffix = win
        .unit
        .as_deref()
        .or(unit)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|u| format!(" {u}"))
        .unwrap_or_default();
    let pct_str = win
        .usage_percent
        .filter(|p| p.is_finite())
        .or_else(|| {
            let (Some(u), Some(l)) = (win.used, win.limit) else {
                return None;
            };
            (u.is_finite() && l.is_finite() && l > 0.0).then_some(u / l * 100.0)
        })
        .map(|p| format!("{}%", format_quota_number(p)));

    match (win.used, win.limit) {
        (Some(u), Some(l)) => {
            let base = format!(
                "{} / {}{}",
                format_quota_number(u),
                format_quota_number(l),
                unit_suffix
            );
            match pct_str {
                Some(p) => format!("{base} · {p}"),
                None => base,
            }
        }
        (None, Some(l)) => {
            let base = format!("上限 {}{}", format_quota_number(l), unit_suffix);
            match pct_str {
                Some(p) => format!("{base} · {p}"),
                None => base,
            }
        }
        (Some(u), None) => {
            let base = format!("已用 {}{}", format_quota_number(u), unit_suffix);
            match pct_str {
                Some(p) => format!("{base} · {p}"),
                None => base,
            }
        }
        (None, None) => pct_str.unwrap_or_else(|| "—".into()),
    }
}

pub fn format_quota_remaining(win: &ProviderQuotaWindow, unit: Option<&str>) -> Option<String> {
    let (Some(used), Some(limit)) = (win.used, win.limit) else {
        return None;
    };
    if !used.is_finite() || !limit.is_finite() || limit <= 0.0 {
        return None;
    }
    let left = (limit - used).max(0.0);
    let unit_suffix = win
        .unit
        .as_deref()
        .or(unit)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|u| format!(" {u}"))
        .unwrap_or_default();
    Some(format!("剩余 {}{}", format_quota_number(left), unit_suffix))
}

pub fn format_quota_reset_countdown(win: &ProviderQuotaWindow, now_secs: u64) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(ts) = win
        .resets_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(target_secs) = parse_iso8601_unix_secs(ts) {
            if target_secs > now_secs {
                let diff = target_secs - now_secs;
                if diff >= 86_400 {
                    let days = diff / 86_400;
                    let hours = (diff % 86_400) / 3_600;
                    if hours > 0 {
                        parts.push(format!("{days} 天 {hours} 小时后重置"));
                    } else {
                        parts.push(format!("{days} 天后重置"));
                    }
                } else if diff >= 3_600 {
                    let hours = diff / 3_600;
                    let mins = (diff % 3_600) / 60;
                    if mins > 0 {
                        parts.push(format!("{hours} 小时 {mins} 分钟后重置"));
                    } else {
                        parts.push(format!("{hours} 小时后重置"));
                    }
                } else if diff >= 60 {
                    parts.push(format!("{} 分钟后重置", diff / 60));
                } else {
                    parts.push("即将重置".into());
                }
            } else {
                parts.push("即将重置".into());
            }
        } else {
            let compact = ts
                .strip_suffix('Z')
                .map(|s| format!("{} UTC", s.replace('T', " ")))
                .unwrap_or_else(|| ts.replace('T', " "));
            parts.push(format!("重置 {compact}"));
        }
    }
    if let Some(rem) = win.remaining_resets {
        parts.push(format!("剩余 {rem} 次重置"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub mod context_card;
pub mod context_card_viz;
pub mod log_parser;
pub mod mismatch;
pub mod overview;
pub mod requests;
pub mod trace_drawer;
