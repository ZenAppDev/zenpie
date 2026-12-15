//! Google Material 3 Insights pages (`用量与额度`, `请求记录`, and `运行日志`).
//!
//! Shared telemetry, local-timezone timestamp, and provider quota helpers live here; page
//! renderers, the stateful log browser, and the 520px trace detail drawer live in child modules
//! under `ui/usage/`.

pub(in crate::ui) mod context_card;
mod context_card_viz;
pub(super) mod log_parser;
mod logs;
mod mismatch;
mod overview;
mod requests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_mismatch;
pub(super) mod trace_drawer;

use std::collections::BTreeSet;

use cpui::Ui;
use zenpie_api::{
    PoolStatus, ProviderQuotaEntry, ProviderQuotaResponse, ProviderQuotaSnapshot,
    ProviderQuotaStatus, ProviderQuotaWindow,
};

pub(in crate::ui) use overview::{observer_has_network_destination, resolve_observer_display_name};
pub(in crate::ui) use requests::trace_model_window_and_reasoning;

use super::ShellView;
use crate::federation::TraceRow;
use crate::shell::PageId;

/// Pure telemetry summary aggregated from live request traces.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct UsageTelemetrySummary {
    pub(super) total_requests: usize,
    pub(super) today_requests: usize,
    pub(super) inference_requests: usize,
    pub(super) tool_call_inference_requests: usize,
    pub(super) mcp_requests: usize,
    pub(super) error_requests: usize,
    pub(super) has_token_data: bool,
    pub(super) has_cache_data: bool,
    pub(super) input_tokens: u64,
    pub(super) output_tokens: u64,
    pub(super) reasoning_tokens: u64,
    pub(super) cache_read_tokens: u64,
    pub(super) cache_write_tokens: u64,
    pub(super) cache_hit_rate_pct: Option<f64>,
    pub(super) avg_ttft_ms: Option<u64>,
    pub(super) p50_ttft_ms: Option<u64>,
    pub(super) avg_latency_ms: Option<u64>,
    pub(super) output_tokens_per_sec: Option<f64>,
}

impl UsageTelemetrySummary {
    pub(super) fn total_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    pub(super) fn from_plugin_summary(s: &zenpie_api::UsageSummaryDto) -> Self {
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
            cache_hit_rate_pct: s.cache_hit_rate_pct,
            avg_ttft_ms: s.avg_ttft_ms,
            p50_ttft_ms: s.p50_ttft_ms,
            avg_latency_ms: s.avg_latency_ms,
            output_tokens_per_sec: s.output_tps,
        }
    }

    pub(super) fn from_traces(traces: &[TraceRow]) -> Self {
        Self::from_traces_at(traces, zenpie_x::now_unix_secs())
    }

    pub(super) fn from_traces_at(traces: &[TraceRow], now_unix_secs: u64) -> Self {
        let day_start_ms =
            zenpie_x::local_time::local_day_start_unix_secs(now_unix_secs).saturating_mul(1_000);
        let mut s = Self {
            total_requests: traces.len(),
            ..Self::default()
        };
        let mut ttfts: Vec<u64> = Vec::new();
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
            if !t.tool_calls.is_empty()
                || matches!(t.stop_reason.as_deref(), Some("tool_use" | "tool_calls"))
            {
                s.tool_call_inference_requests += 1;
            }
            latency_sum = latency_sum.saturating_add(t.total_ms);
            if let Some(ttft) = t.ttft_ms {
                ttfts.push(ttft);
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
        if s.inference_requests > 0 {
            s.avg_latency_ms = Some(latency_sum / s.inference_requests as u64);
        }
        if tps_tokens > 0 && tps_gen_ms > 0 {
            s.output_tokens_per_sec = Some(tps_tokens as f64 / (tps_gen_ms as f64 / 1000.0));
        }
        s
    }
}

/// Compute normalized total input tokens for a trace, handling legacy unnormalized records
/// where `input_tokens` excluded `cache_read_tokens` / `cache_write_tokens`.
pub(super) fn normalized_trace_input_tokens(t: &TraceRow) -> u64 {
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

/// Minimum streaming decode window (ms) required before subtracting `ttft_ms` from `total_ms`.
/// Smaller deltas are dominated by TCP/channel read overhead, non-streaming single-body arrivals,
/// or buffered SSE flushes.
const MIN_DECODE_MS: u64 = 100;
/// Decode speed threshold (tok/s) above which a heavily TTFT-dominated request (`ttft >= 75%`
/// of `total_ms`) is treated as a collapsed/buffered burst (e.g. hidden server-side reasoning
/// counted inside `output_tokens` or buffered SSE flushed over 100–300 ms).
const SUSPICIOUS_COLLAPSED_TPS: f64 = 2_000.0;

/// Compute the effective output generation duration (ms) for throughput (`tok/s`) calculation.
///
/// Uses `total_ms - ttft_ms` only when there are multiple output tokens and a measurable,
/// physically plausible decode window; otherwise falls back to end-to-end `total_ms`.
pub(crate) fn effective_gen_ms(ttft_ms: Option<u64>, total_ms: u64, output_tokens: u64) -> u64 {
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

/// Format a token count compactly using `K` (10^3), `M` (10^6), and `B` (10^9, 10亿).
///
/// Uses integer half-up rounding with carry promotion across tier boundaries so boundary
/// values like `999_950` and `999_995_000` promote cleanly to `"1M"` / `"1B"` instead of
/// producing `"1000K"` / `"1000M"`.
pub(crate) fn format_token_count(n: u64) -> String {
    const THOUSAND: u64 = 1_000;
    const K_PROMOTE_THRESHOLD: u64 = 999_950;
    const M_PROMOTE_THRESHOLD: u64 = 999_995_000;

    fn format_hundredths(scaled_hundredths: u128, suffix: char) -> String {
        let whole = scaled_hundredths / 100;
        let frac = scaled_hundredths % 100;
        if frac == 0 {
            format!("{whole}{suffix}")
        } else if frac % 10 == 0 {
            format!("{whole}.{}{suffix}", frac / 10)
        } else {
            format!("{whole}.{frac:02}{suffix}")
        }
    }

    if n >= M_PROMOTE_THRESHOLD {
        let hundredths = (u128::from(n) + 5_000_000) / 10_000_000;
        format_hundredths(hundredths, 'B')
    } else if n >= K_PROMOTE_THRESHOLD {
        let hundredths = (u128::from(n) + 5_000) / 10_000;
        format_hundredths(hundredths, 'M')
    } else if n >= THOUSAND {
        let tenths = (u128::from(n) + 50) / 100;
        let whole = tenths / 10;
        let frac = tenths % 10;
        if frac == 0 {
            format!("{whole}K")
        } else {
            format!("{whole}.{frac}K")
        }
    } else {
        n.to_string()
    }
}

pub(super) fn format_duration_ms(ms: u64) -> String {
    if ms >= 60_000 {
        format!("{}m{}s", ms / 60_000, (ms % 60_000) / 1_000)
    } else if ms >= 1_000 {
        let s = format!("{:.2}", ms as f64 / 1_000.0);
        format!("{} s", s.trim_end_matches('0').trim_end_matches('.'))
    } else {
        format!("{ms} ms")
    }
}

fn split_iso8601_time_and_offset(time_part: &str) -> Option<(&str, i64)> {
    let trimmed = time_part.trim();
    if let Some(stripped) = trimmed
        .strip_suffix('Z')
        .or_else(|| trimmed.strip_suffix('z'))
    {
        return Some((stripped, 0));
    }
    if let Some(idx) = trimmed.rfind(['+', '-'])
        && idx > 0
    {
        let off_str = &trimmed[idx..];
        let sign = if off_str.starts_with('+') {
            1i64
        } else {
            -1i64
        };
        let body = &off_str[1..];
        let (h_str, m_str) = match body.split_once(':') {
            Some((h, m)) => (h, m),
            None if body.len() == 4 && body.bytes().all(|b| b.is_ascii_digit()) => {
                (&body[..2], &body[2..])
            }
            None => (body, "0"),
        };
        if let (Ok(hours), Ok(mins)) = (h_str.parse::<i64>(), m_str.parse::<i64>())
            && (0..=23).contains(&hours)
            && (0..=59).contains(&mins)
        {
            return Some((&trimmed[..idx], sign * (hours * 3_600 + mins * 60)));
        }
        return None;
    }
    Some((trimmed, 0))
}

/// Parse ISO-8601 timestamp (`YYYY-MM-DDTHH:MM:SSZ`, `±HH:MM`, or naive UTC) into true UTC Unix seconds.
pub(super) fn parse_iso8601_unix_secs(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    let (date_part, time_part) = trimmed
        .split_once('T')
        .or_else(|| trimmed.split_once(' '))?;
    let mut d_it = date_part.split('-');
    let year: i64 = d_it.next()?.parse().ok()?;
    let month: u32 = d_it.next()?.parse().ok()?;
    let day: u32 = d_it.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || d_it.next().is_some() {
        return None;
    }
    let (time_no_tz, offset_secs) = split_iso8601_time_and_offset(time_part)?;
    let time_clean = time_no_tz.split('.').next().unwrap_or(time_no_tz);
    let mut t_it = time_clean.split(':');
    let hour: i64 = t_it.next()?.parse().ok()?;
    let minute: i64 = t_it.next()?.parse().ok()?;
    let second: i64 = t_it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=59).contains(&second) {
        return None;
    }
    let days = zenpie_x::local_time::days_from_civil(year, month, day);
    let naive_secs = days * 86_400 + hour * 3_600 + minute * 60 + second;
    let utc_secs = naive_secs - offset_secs;
    u64::try_from(utc_secs).ok()
}

/// Format millisecond Unix timestamp into local `HH:MM:SS`.
pub(super) fn format_timestamp_hms(ms: u64) -> Option<String> {
    if ms == 0 {
        return None;
    }
    let (_, _, _, h, m, s, _) = zenpie_x::local_time::civil_local_from_unix_secs(ms / 1_000);
    Some(format!("{h:02}:{m:02}:{s:02}"))
}

/// Format millisecond Unix timestamp into full local `YYYY-MM-DD HH:MM:SS (UTC±HH:MM)`.
pub(super) fn format_timestamp_full(ms: u64) -> Option<String> {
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

/// Format Unix seconds into short local `MM-DD HH:MM`.
pub(super) fn format_unix_secs_short(secs: u64) -> String {
    if secs == 0 {
        return "—".into();
    }
    let (_, mo, d, h, m, _, _) = zenpie_x::local_time::civil_local_from_unix_secs(secs);
    format!("{mo:02}-{d:02} {h:02}:{m:02}")
}

/// Only keep configured providers with quota data or query errors; hide `Unsupported` and
/// plain `Unconfigured` entries.
pub(super) fn visible_quota_entries(resp: &ProviderQuotaResponse) -> Vec<&ProviderQuotaEntry> {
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

/// Unconfigured quota entries that merit an actionable management-key setup prompt, deduplicated
/// across plans sharing the same `(plugin_id, quota_pool)`.
pub(super) fn actionable_unconfigured_quotas<'a>(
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

pub(super) fn quota_window_ratio(win: &ProviderQuotaWindow) -> Option<f32> {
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

pub(super) fn primary_quota_max_ratio(snap: &ProviderQuotaSnapshot) -> f32 {
    snap.windows
        .iter()
        .filter(|w| !w.aside)
        .filter_map(quota_window_ratio)
        .fold(0.0_f32, f32::max)
}

pub(super) fn format_quota_number(v: f64) -> String {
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

pub(super) fn format_quota_money(amount: f64, currency: Option<&str>) -> String {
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

pub(super) fn format_quota_balance(snap: &ProviderQuotaSnapshot) -> Option<String> {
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

pub(super) fn format_quota_window_detail(win: &ProviderQuotaWindow, unit: Option<&str>) -> String {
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

pub(super) fn format_quota_remaining(
    win: &ProviderQuotaWindow,
    unit: Option<&str>,
) -> Option<String> {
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

pub(super) fn format_quota_reset_countdown(
    win: &ProviderQuotaWindow,
    now_secs: u64,
) -> Option<String> {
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

impl ShellView {
    /// Select or clear the currently inspected request trace for the right-side detail drawer.
    pub(in crate::ui) fn select_trace(&mut self, trace_id: Option<String>) {
        if let Some(live) = &mut self.live {
            match &trace_id {
                Some(id) => live.usage.ensure_trace_detail_loaded(id, &live.tx),
                None => live.usage.clear_trace_detail(),
            }
            live.selected_trace_id = trace_id;
        }
    }

    /// Entry dispatcher called by `ui/router.rs` for `PageId::Usage`, `PageId::Requests`, and `PageId::Logs`.
    pub(super) fn live_usage(&mut self, ui: &mut Ui<'_>) {
        match self.page {
            PageId::Requests => self.live_requests_page(ui),
            PageId::Logs => self.live_logs_page(ui),
            _ => self.live_usage_overview_page(ui),
        }
    }
}
