//! Google Material 3 Insights pages:
//! - `PageId::Usage` (`用量与额度`): 4-metric KPI strip (`tabular-nums`) + provider quota & balance cards
//!   with smooth progress bars, reset countdowns, privacy masking, and actionable management-key setup.
//! - `PageId::Requests` (`请求记录`): real-time `Agent -> ZenPie -> Provider` orbital flow canvas
//!   (`flow_canvas.rs`) paired with clickable compact request rows (`state_layer_hover`) and a
//!   smooth `animate_sheet_enter` 520px right detail drawer (`RequestDetailSheet`).
//! - `PageId::Logs` (`运行日志`): connected switch between live gateway logs (level filter + search)
//!   and persistent rolling log files under `~/.zenpie/logs/` (`LoadLogTail` + `OpenLogsDir`).

use std::cell::Cell;
use std::collections::BTreeSet;

use gpui_kit::base::Disableable;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, IconName};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    LogEntry, LogFileInfo, ObserverCircuitState, PoolStatus, ProviderQuotaEntry,
    ProviderQuotaResponse, ProviderQuotaSnapshot, ProviderQuotaStatus, ProviderQuotaWindow,
    TraceHop,
};

use super::components::{
    CleanScrollColumn, c, dot, empty_state_card, mask_account, metric_text, mono, page_header_bar,
    scaled_rem, scroll_column, section_divider, section_heading, status_pill, text, tonal_section,
    weight,
};
use super::key_sheet::open_add_key_sheet;
use super::motion::{animate_sheet_enter, state_layer_hover};
use super::state::{LiveMatrix, format_bytes, format_synced_ago, pipeline_status_to_config};
use super::*;
use crate::federation::TraceRow;
use crate::session::Command;

thread_local! {
    static REQUEST_FILTER: Cell<usize> = const { Cell::new(0) };
}

/// Pure telemetry summary aggregated from live request traces (unit-tested).
#[derive(Debug, Clone, Default, PartialEq)]
struct UsageTelemetrySummary {
    total_requests: usize,
    today_requests: usize,
    inference_requests: usize,
    mcp_requests: usize,
    error_requests: usize,
    has_token_data: bool,
    has_cache_data: bool,
    input_tokens: u64,
    output_tokens: u64,
    reasoning_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    cache_hit_rate_pct: Option<f64>,
    avg_ttft_ms: Option<u64>,
    p50_ttft_ms: Option<u64>,
    avg_latency_ms: Option<u64>,
    output_tokens_per_sec: Option<f64>,
}

impl UsageTelemetrySummary {
    fn total_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    fn from_traces(traces: &[TraceRow]) -> Self {
        Self::from_traces_at(traces, zenpie_x::now_unix_secs())
    }

    fn from_traces_at(traces: &[TraceRow], now_unix_secs: u64) -> Self {
        let day_start_ms = (now_unix_secs - (now_unix_secs % 86_400)).saturating_mul(1_000);
        let mut s = Self {
            total_requests: traces.len(),
            ..Self::default()
        };
        let mut ttfts: Vec<u64> = Vec::new();
        let mut latency_sum: u64 = 0;
        let mut tps_tokens: u64 = 0;
        let mut tps_gen_ms: u64 = 0;

        for t in traces {
            if t.started_at_ms == 0 || t.started_at_ms >= day_start_ms {
                s.today_requests += 1;
            }
            if t.status >= 400 || t.error_summary.is_some() {
                s.error_requests += 1;
            }
            if t.kind == "mcp" {
                s.mcp_requests += 1;
                continue;
            }
            s.inference_requests += 1;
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
                let gen_ms = effective_gen_ms(t.ttft_ms, t.total_ms);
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
        }

        if s.input_tokens > 0 {
            s.cache_hit_rate_pct = Some(
                ((s.cache_read_tokens as f64 / s.input_tokens as f64) * 100.0).clamp(0.0, 100.0),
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

fn effective_gen_ms(ttft_ms: Option<u64>, total_ms: u64) -> u64 {
    match ttft_ms {
        Some(ttft) if total_ms > ttft => total_ms - ttft,
        _ => total_ms,
    }
}

fn trace_output_tps(t: &TraceRow) -> Option<f64> {
    let out = t.output_tokens?;
    let gen_ms = effective_gen_ms(t.ttft_ms, t.total_ms);
    if out > 0 && gen_ms > 0 {
        Some(out as f64 / (gen_ms as f64 / 1000.0))
    } else {
        None
    }
}

fn trace_cache_hit_pct(t: &TraceRow) -> Option<u32> {
    let inp = t.input_tokens?;
    let read = t.cache_read_tokens?;
    if inp == 0 || read == 0 {
        return None;
    }
    Some(
        ((read as f64 / inp as f64) * 100.0)
            .round()
            .clamp(0.0, 100.0) as u32,
    )
}

fn trace_model_callout(t: &TraceRow) -> Option<String> {
    if let Some(served) = t
        .served_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && served != t.target.trim()
    {
        return Some(served.to_string());
    }
    if let Some(actual) = t
        .actual_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        && actual != t.target.trim()
    {
        return Some(actual.to_string());
    }
    None
}

fn trace_status_kind(t: &TraceRow) -> Status {
    if t.status >= 400 || t.error_summary.is_some() {
        if t.status == 499 {
            Status::Warn
        } else {
            Status::Error
        }
    } else if t.cross_zone_fallback
        || t.hops
            .iter()
            .any(|h| h.outcome == "failed" || h.outcome == "blocked")
    {
        Status::Warn
    } else if (200..300).contains(&t.status) {
        Status::Ok
    } else {
        Status::Idle
    }
}

fn format_effort_label(effort: &str) -> String {
    match effort.trim().to_ascii_lowercase().as_str() {
        "off" | "none" => "off".into(),
        "minimal" => "minimal".into(),
        "low" => "low".into(),
        "medium" => "medium".into(),
        "high" => "high".into(),
        "xhigh" => "xhigh".into(),
        "max" => "max".into(),
        other => other.to_string(),
    }
}

fn format_protocol_name(raw: &str) -> String {
    match crate::agent_sync::normalize_protocol(raw).as_str() {
        "openai_chat" => "OpenAI".into(),
        "openai_responses" => "OpenAI Responses".into(),
        "anthropic" => "Anthropic".into(),
        "gemini" => "Gemini".into(),
        "embeddings" => "Embeddings".into(),
        "rerank" => "Rerank".into(),
        "systemone" => "SystemOne".into(),
        other => other.to_string(),
    }
}

fn format_trace_protocol(t: &TraceRow) -> Option<String> {
    let inbound = t
        .protocol
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(format_protocol_name);
    let upstream = t
        .upstream_protocol
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(format_protocol_name);
    match (inbound, upstream, t.translated) {
        (Some(a), Some(b), true) if a != b => Some(format!("{a} → {b}")),
        (Some(a), Some(b), _) if a != b => Some(format!("{a} → {b}")),
        (Some(a), _, _) => Some(a),
        (None, Some(b), _) => Some(b),
        (None, None, _) => None,
    }
}

fn format_stop_reason(reason: &str) -> String {
    match reason.trim() {
        "end_turn" | "stop" | "STOP" => "正常完成".into(),
        "max_tokens" | "length" | "MAX_TOKENS" => "达到长度上限".into(),
        "tool_use" | "tool_calls" => "调用外部工具".into(),
        "content_filter" | "safety" | "SAFETY" => "触发安全过滤".into(),
        "stop_sequence" => "命中停止词".into(),
        other => other.to_string(),
    }
}

fn format_token_count(n: u64) -> String {
    if n >= 1_000_000 {
        let s = format!("{:.2}", n as f64 / 1_000_000.0);
        format!("{}M", s.trim_end_matches('0').trim_end_matches('.'))
    } else if n >= 1_000 {
        let s = format!("{:.1}", n as f64 / 1_000.0);
        format!("{}K", s.trim_end_matches('0').trim_end_matches('.'))
    } else {
        n.to_string()
    }
}

fn format_duration_ms(ms: u64) -> String {
    if ms >= 60_000 {
        format!("{}m{}s", ms / 60_000, (ms % 60_000) / 1_000)
    } else if ms >= 1_000 {
        let s = format!("{:.2}", ms as f64 / 1_000.0);
        format!("{} s", s.trim_end_matches('0').trim_end_matches('.'))
    } else {
        format!("{ms} ms")
    }
}

#[cfg(test)]
fn format_token_pair(input: Option<u64>, output: Option<u64>) -> String {
    if input.is_none() && output.is_none() {
        return "—".into();
    }
    format!(
        "{} / {}",
        input.map_or_else(|| "—".into(), format_token_count),
        output.map_or_else(|| "—".into(), format_token_count)
    )
}

#[cfg(test)]
fn format_cache_pair(read: Option<u64>, write: Option<u64>) -> String {
    if read.is_none() && write.is_none() {
        return "—".into();
    }
    format!(
        "{} / {}",
        format_token_count(read.unwrap_or(0)),
        format_token_count(write.unwrap_or(0))
    )
}

/// Convert Unix seconds to `(year, month, day, hour, minute, second)` in UTC.
fn civil_from_unix_secs(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = (rem / 3_600) as u32;
    let minute = ((rem % 3_600) / 60) as u32;
    let second = (rem % 60) as u32;

    // Howard Hinnant's civil_from_days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32, hour, minute, second)
}

/// Parse standard ISO-8601 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ` or with fractional secs / space).
fn parse_iso8601_unix_secs(raw: &str) -> Option<u64> {
    let trimmed = raw.trim().strip_suffix('Z').unwrap_or(raw.trim());
    let (date_part, time_part) = trimmed
        .split_once('T')
        .or_else(|| trimmed.split_once(' '))?;
    let mut d_it = date_part.split('-');
    let year: i64 = d_it.next()?.parse().ok()?;
    let month: u32 = d_it.next()?.parse().ok()?;
    let day: u32 = d_it.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let time_clean = time_part.split(['.', '+', '-']).next().unwrap_or(time_part);
    let mut t_it = time_clean.split(':');
    let hour: u64 = t_it.next()?.parse().ok()?;
    let minute: u64 = t_it.next()?.parse().ok()?;
    let second: u64 = t_it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    if hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    // Howard Hinnant's days_from_civil.
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    if days < 0 {
        return None;
    }
    Some((days as u64) * 86_400 + hour * 3_600 + minute * 60 + second)
}

pub(super) fn format_timestamp_hms(ms: u64) -> Option<String> {
    if ms == 0 {
        return None;
    }
    let (_, _, _, h, m, s) = civil_from_unix_secs(ms / 1_000);
    Some(format!("{h:02}:{m:02}:{s:02}"))
}

fn format_timestamp_full(ms: u64) -> Option<String> {
    if ms == 0 {
        return None;
    }
    let (y, mo, d, h, m, s) = civil_from_unix_secs(ms / 1_000);
    Some(format!("{y:04}-{mo:02}-{d:02} {h:02}:{m:02}:{s:02} UTC"))
}

fn format_unix_secs_short(secs: u64) -> String {
    if secs == 0 {
        return "—".into();
    }
    let (_, mo, d, h, m, _) = civil_from_unix_secs(secs);
    format!("{mo:02}-{d:02} {h:02}:{m:02}")
}

/// Only keep configured providers with quota data or query errors; hide `Unsupported` and
/// plain `Unconfigured` entries (for example, hide MiniMax Global when only MiniMax CN is set).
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

/// Unconfigured quota entries that merit an actionable "去填写管理密钥" prompt (for example,
/// ZenMux Builder / PayG reporting an unconfigured `zenmux-management` key pool, or a provider
/// whose plugin already has active credentials in another pool). Multiple plans sharing the same
/// `(plugin_id, quota_pool)` are deduplicated into one clean prompt.
fn actionable_unconfigured_quotas<'a>(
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

fn quota_window_ratio(win: &ProviderQuotaWindow) -> Option<f32> {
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

fn primary_quota_max_ratio(snap: &ProviderQuotaSnapshot) -> f32 {
    snap.windows
        .iter()
        .filter(|w| !w.aside)
        .filter_map(quota_window_ratio)
        .fold(0.0_f32, f32::max)
}

fn format_quota_number(v: f64) -> String {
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

fn format_quota_money(amount: f64, currency: Option<&str>) -> String {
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

fn format_quota_balance(snap: &ProviderQuotaSnapshot) -> Option<String> {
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

fn format_quota_window_detail(win: &ProviderQuotaWindow, unit: Option<&str>) -> String {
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

fn format_quota_remaining(win: &ProviderQuotaWindow, unit: Option<&str>) -> Option<String> {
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

#[cfg(test)]
fn format_quota_reset(win: &ProviderQuotaWindow) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(ts) = win
        .resets_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let compact = ts
            .strip_suffix('Z')
            .map(|s| format!("{} UTC", s.replace('T', " ")))
            .unwrap_or_else(|| ts.replace('T', " "));
        parts.push(format!("重置 {compact}"));
    }
    if let Some(rem) = win.remaining_resets {
        parts.push(format!("剩余 {rem} 次重置"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

fn format_quota_reset_countdown(win: &ProviderQuotaWindow, now_secs: u64) -> Option<String> {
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

/// Rounded tonal list container for Request/Log lists with `flex_shrink_0()` so CSS Flexbox §4.5 /
/// Taffy 0.16.1 never collapses an `overflow_hidden()` flex child to `0px` automatic min-height.
fn requests_list_section(p: &Palette) -> Div {
    tonal_section(p).flex_shrink_0().overflow_hidden()
}

/// Vertical wheel-only scrollable column with zero scrollbar chrome for Usage, Requests,
/// Request Detail, and Logs panes.
fn requests_scroll_column(id: impl Into<ElementId>) -> CleanScrollColumn {
    scroll_column(id)
}

impl ShellView {
    /// Entry dispatcher called by `ui.rs` for `PageId::Usage`, `PageId::Requests`, and `PageId::Logs`.
    pub(super) fn live_usage(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        match self.page {
            PageId::Requests => self.live_requests_page(live, cx),
            PageId::Logs => self.live_logs_page(live, cx),
            _ => self.live_usage_overview_page(live, cx),
        }
    }

    // ------------------------------------------------------------------ 1. 用量与额度 (PageId::Usage)

    #[inline(never)]
    fn live_usage_overview_page(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let tel = UsageTelemetrySummary::from_traces(&live.traces);

        let subtitle = match live.usage_last_refreshed {
            Some(ts) => format!(
                "实时统计模型用量、缓存效率与供应商额度 · {}",
                format_synced_ago(Some(ts))
            ),
            None => "实时统计模型用量、缓存效率与各供应商剩余额度".to_string(),
        };

        let header = page_header_bar(
            p,
            "用量与额度",
            Some(subtitle.into()),
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("usage-goto-requests")
                            .label("查看请求记录")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.goto(PageId::Requests);
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("usage-quota-refresh")
                            .label(if live.provider_quotas_loading {
                                "查询中…"
                            } else {
                                "刷新额度"
                            })
                            .icon(IconName::RefreshCw)
                            .outline()
                            .compact()
                            .disabled(live.provider_quotas_loading)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.provider_quotas_loading = true;
                                    let _ = live.tx.send(Command::RefreshProviderQuotas);
                                }
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            ),
        );

        // 4-Metric KPI Strip inside one calm tonal container (zero nested card cages).
        let req_val = format!("{}", tel.today_requests);
        let req_note = if tel.error_requests > 0 {
            format!(
                "对话 {} · 工具 {} · 异常 {}",
                tel.inference_requests, tel.mcp_requests, tel.error_requests
            )
        } else {
            format!(
                "对话 {} · 工具 {}",
                tel.inference_requests, tel.mcp_requests
            )
        };
        let req_st = if tel.error_requests > 0 {
            Status::Error
        } else if tel.today_requests > 0 {
            Status::Ok
        } else {
            Status::Idle
        };

        let token_val = if tel.has_token_data {
            format!(
                "{} / {}",
                format_token_count(tel.input_tokens),
                format_token_count(tel.output_tokens)
            )
        } else {
            "0 / 0".into()
        };
        let token_note = if tel.reasoning_tokens > 0 {
            format!(
                "累计 {} · 含 {} 思考",
                format_token_count(tel.total_tokens()),
                format_token_count(tel.reasoning_tokens)
            )
        } else if tel.has_token_data {
            format!("累计 {} Token", format_token_count(tel.total_tokens()))
        } else {
            "等待模型调用上报用量".into()
        };

        let (cache_val, cache_fg, cache_st) = match tel.cache_hit_rate_pct {
            Some(rate) if rate >= 50.0 => (format!("{rate:.1}%"), p.ok, Status::Ok),
            Some(rate) if rate > 0.0 => (format!("{rate:.1}%"), p.accent_text(), Status::Ok),
            Some(rate) => (format!("{rate:.1}%"), p.text_primary, Status::Idle),
            None => ("—".into(), p.text_primary, Status::Idle),
        };
        let cache_note = if tel.has_cache_data || tel.has_token_data {
            format!(
                "读取 {} · 写入 {}",
                format_token_count(tel.cache_read_tokens),
                format_token_count(tel.cache_write_tokens)
            )
        } else {
            "支持提示词缓存命中统计".into()
        };

        let latency_val = tel
            .avg_latency_ms
            .map(format_duration_ms)
            .unwrap_or_else(|| "—".into());
        let latency_note = match (tel.avg_ttft_ms, tel.output_tokens_per_sec) {
            (Some(ttft), Some(tps)) => {
                format!("首字 {} · {:.1} tok/s", format_duration_ms(ttft), tps)
            }
            (Some(ttft), None) => format!("首字延迟 {}", format_duration_ms(ttft)),
            (None, Some(tps)) => format!("平均生成 {tps:.1} tok/s"),
            (None, None) => "等待响应耗时统计".into(),
        };
        let latency_st = match tel.avg_ttft_ms {
            Some(ms) if ms >= 5_000 => Status::Warn,
            Some(_) => Status::Ok,
            None => Status::Idle,
        };

        let kpis = [
            ("今日请求", req_val, req_note, p.text_primary, req_st),
            (
                "输入 / 输出 Token",
                token_val,
                token_note,
                p.text_primary,
                if tel.has_token_data {
                    Status::Ok
                } else {
                    Status::Idle
                },
            ),
            ("缓存命中", cache_val, cache_note, cache_fg, cache_st),
            (
                "平均耗时",
                latency_val,
                latency_note,
                p.text_primary,
                latency_st,
            ),
        ];

        let mut kpi_strip = tonal_section(p)
            .flex_shrink_0()
            .flex_row()
            .py(px(18.))
            .px(px(6.));
        for (idx, (label, val, note, fg, st)) in kpis.into_iter().enumerate() {
            kpi_strip = kpi_strip.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(16.))
                    .when(idx > 0, |d| {
                        d.border_l_1().border_color(c(p.outline_variant()))
                    })
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(text(type_scale::SUB, p.text_secondary, label))
                    .child(metric_text(fg, val))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(dot(p, st))
                            .child(
                                text(type_scale::SUB, p.text_secondary, note)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            ),
                    ),
            );
        }

        let mut body = requests_scroll_column("live-usage-scroll")
            .gap(px(20.))
            .child(kpi_strip)
            .child(self.provider_quota_section(live, cx));

        if !live.pipeline.observers.is_empty() {
            body = body.child(self.pipeline_observer_section(live, cx));
        }

        self.padded()
            .min_h_0()
            .overflow_hidden()
            .gap(px(16.))
            .child(header.flex_shrink_0())
            .child(body)
            .into_any_element()
    }

    #[inline(never)]
    fn provider_quota_section(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let hide_accounts = self.hide_accounts();
        let now_secs = zenpie_x::now_unix_secs();

        let Some(resp) = &live.provider_quotas else {
            if live.provider_quotas_loading {
                return tonal_section(p)
                    .flex_shrink_0()
                    .p(px(20.))
                    .gap(px(8.))
                    .child(section_heading(
                        p,
                        IconName::ChartPie,
                        "供应商额度与余额",
                        Some(
                            text(type_scale::SUB, p.text_secondary, "正在查询额度信息…")
                                .into_any_element(),
                        ),
                    ))
                    .into_any_element();
            }
            return empty_state_card(
                p,
                IconName::ChartPie,
                "尚未查询供应商额度",
                "点击右上角「刷新额度」，获取已配置模型供应商的套餐用量与账户余额。",
                Some(
                    Button::new("quota-empty-refresh")
                        .label("立即查询")
                        .primary()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                live.provider_quotas_loading = true;
                                let _ = live.tx.send(Command::RefreshProviderQuotas);
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            )
            .flex_shrink_0()
            .into_any_element();
        };

        let visible = visible_quota_entries(resp);
        let unconfigured = actionable_unconfigured_quotas(resp, &live.keypools);

        if visible.is_empty() && unconfigured.is_empty() {
            return empty_state_card(
                p,
                IconName::ChartPie,
                "暂无可显示的供应商额度",
                "为支持额度查询的模型供应商填写密钥后，这里会自动展示套餐使用进度与余额。",
                Some(
                    Button::new("quota-goto-providers")
                        .label("前往模型供应商")
                        .outline()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.goto(PageId::Providers);
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            )
            .flex_shrink_0()
            .into_any_element();
        }

        let sync_note = if live.provider_quotas_loading {
            format!("{} · 刷新中…", format_synced_ago(Some(resp.fetched_at)))
        } else {
            format_synced_ago(Some(resp.fetched_at))
        };

        let mut container = tonal_section(p)
            .flex_shrink_0()
            .p(px(20.))
            .gap(px(14.))
            .child(section_heading(
                p,
                IconName::ChartPie,
                if visible.is_empty() {
                    "供应商额度与余额".to_string()
                } else {
                    format!("供应商额度与余额（{}）", visible.len())
                },
                Some(text(type_scale::SUB, p.text_secondary, sync_note).into_any_element()),
            ));

        for entry in visible {
            let raw_title = if entry.label.trim().is_empty() {
                entry.provider_id.clone()
            } else {
                entry.label.clone()
            };
            let title = mask_account(&raw_title, hide_accounts);

            let (status_dot, tier_label, right_el) = match entry.status {
                ProviderQuotaStatus::Ok => {
                    let snap = entry.quota.as_ref();
                    let max_ratio = snap.map_or(0.0_f32, primary_quota_max_ratio);
                    let warn = snap.is_some_and(|s| {
                        s.healthy == Some(false)
                            || s.warning.as_deref().is_some_and(|w| !w.trim().is_empty())
                            || s.balance.is_some_and(|b| b < 0.0)
                            || max_ratio >= 0.85
                    });
                    let st = if warn { Status::Warn } else { Status::Ok };
                    let tier = snap.and_then(|s| {
                        s.tier
                            .as_deref()
                            .map(str::trim)
                            .filter(|t| !t.is_empty())
                            .map(|t| mask_account(t, hide_accounts))
                    });
                    let right = snap.and_then(|s| {
                        if let Some(bal) = format_quota_balance(s) {
                            let color = if s.balance.is_some_and(|b| b < 0.0) {
                                p.error
                            } else {
                                p.text_primary
                            };
                            Some(
                                text((18., 600, 24.), color, bal)
                                    .font_weight(weight(600))
                                    .into_any_element(),
                            )
                        } else {
                            s.account_status
                                .as_deref()
                                .map(str::trim)
                                .filter(|v| !v.is_empty())
                                .map(|v| {
                                    status_pill(p, st, mask_account(v, hide_accounts))
                                        .into_any_element()
                                })
                        }
                    });
                    (st, tier, right)
                }
                ProviderQuotaStatus::Error => (
                    Status::Error,
                    None,
                    Some(status_pill(p, Status::Error, "查询失败").into_any_element()),
                ),
                _ => continue,
            };

            let mut header_left = div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(dot(p, status_dot))
                .child(
                    text(type_scale::GROUP, p.text_primary, title)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                );
            if let Some(tier) = tier_label {
                header_left = header_left.child(
                    text(type_scale::SUB, p.text_secondary, format!("· {tier}"))
                        .whitespace_nowrap(),
                );
            }

            let mut row = div()
                .pt(px(14.))
                .border_t_1()
                .border_color(c(p.outline_variant()))
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .gap(px(12.))
                        .child(header_left)
                        .when_some(right_el, |d, el| d.child(div().flex_none().child(el))),
                );

            match entry.status {
                ProviderQuotaStatus::Ok => {
                    if let Some(snap) = &entry.quota {
                        if let Some(warn) = snap
                            .warning
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            row = row.child(text(type_scale::SUB, p.warn, warn.to_string()));
                        }

                        let mut meta_parts: Vec<String> = Vec::new();
                        if let Some(top_up) = snap.top_up {
                            meta_parts.push(format!(
                                "充值余额 {}",
                                format_quota_money(top_up, snap.currency.as_deref())
                            ));
                        }
                        if let Some(bonus) = snap.bonus {
                            meta_parts.push(format!(
                                "赠金 {}",
                                format_quota_money(bonus, snap.currency.as_deref())
                            ));
                        }
                        if let Some(status) = snap
                            .account_status
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            && format_quota_balance(snap).is_some()
                        {
                            meta_parts
                                .push(format!("状态 {}", mask_account(status, hide_accounts)));
                        }
                        if let Some(exp) = snap
                            .expires_at
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            meta_parts.push(format!("到期 {}", exp.replace('T', " ")));
                        }
                        if !meta_parts.is_empty() {
                            row = row.child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                meta_parts.join(" · "),
                            ));
                        }

                        for win in &snap.windows {
                            let ratio = quota_window_ratio(win);
                            let detail = format_quota_window_detail(win, snap.unit.as_deref());
                            let remaining = format_quota_remaining(win, snap.unit.as_deref());
                            let reset = format_quota_reset_countdown(win, now_secs);

                            let mut numbers_text = detail;
                            if let Some(rem) = remaining {
                                numbers_text.push_str(&format!(" · {rem}"));
                            }

                            let mut bar_row = div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(12.))
                                .child(
                                    div().w(px(136.)).flex_none().child(
                                        text(type_scale::SUB, p.text_secondary, win.name.clone())
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis(),
                                    ),
                                );

                            if let Some(r) = ratio {
                                let bar_color = if r >= 0.95 {
                                    p.error
                                } else if r >= 0.80 {
                                    p.warn
                                } else {
                                    p.primary()
                                };
                                let fill_w = (200.0_f32 * r).round().clamp(0.0, 200.0);
                                bar_row = bar_row.child(
                                    div()
                                        .w(px(200.))
                                        .h(px(8.))
                                        .flex_none()
                                        .rounded_full()
                                        .bg(c(p.surface_container_high()))
                                        .overflow_hidden()
                                        .child(
                                            div()
                                                .w(px(fill_w))
                                                .h_full()
                                                .rounded_full()
                                                .bg(c(bar_color)),
                                        ),
                                );
                            }

                            bar_row = bar_row.child(
                                text(type_scale::SUB, p.text_primary, numbers_text)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            );

                            row = row.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(12.))
                                    .child(bar_row)
                                    .when_some(reset, |d, r| {
                                        d.child(
                                            text(type_scale::SUB, p.text_tertiary(), r)
                                                .flex_none()
                                                .whitespace_nowrap(),
                                        )
                                    }),
                            );
                        }
                    }
                }
                ProviderQuotaStatus::Error => {
                    let err = entry
                        .message
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("查询该供应商额度失败，请稍后重试。");
                    row = row.child(text(type_scale::SUB, p.error, err.to_string()));
                }
                _ => {}
            }

            container = container.child(row);
        }

        // Actionable unconfigured quota prompts (e.g. ZenMux management key `mgr`).
        for entry in unconfigured {
            let raw_title = if entry.label.trim().is_empty() {
                entry.provider_id.clone()
            } else {
                entry.label.clone()
            };
            let title = mask_account(&raw_title, hide_accounts);
            let hint = entry
                .message
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("尚未填写管理密钥，补充后即可实时查看剩余套餐与账户余额。");
            let plugin_id = entry.plugin_id.clone();
            let provider_id = entry.provider_id.clone();
            let quota_pool = entry
                .quota_pool
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let sheet_title = format!("填写管理密钥 · {raw_title}");
            let tx_add = live.tx.clone();

            container = container.child(
                div()
                    .pt(px(14.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(dot(p, Status::Warn))
                                    .child(text(type_scale::BODY, p.text_primary, title)),
                            )
                            .child(text(type_scale::SUB, p.text_secondary, hint.to_string())),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "quota-setup-{}-{}",
                            entry.plugin_id, entry.provider_id
                        )))
                        .label("去填写管理密钥")
                        .outline()
                        .compact()
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                if let Some(pool) = &quota_pool {
                                    open_add_key_sheet(
                                        window,
                                        cx,
                                        tx_add.clone(),
                                        plugin_id.clone(),
                                        pool.clone(),
                                        sheet_title.clone(),
                                    );
                                } else {
                                    super::models::select_provider_group(provider_id.clone(), cx);
                                    this.goto(PageId::Providers);
                                    cx.notify();
                                }
                            },
                        )),
                    ),
            );
        }

        container.into_any_element()
    }

    #[inline(never)]
    fn pipeline_observer_section(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let mut section = tonal_section(p)
            .flex_shrink_0()
            .p(px(20.))
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::Settings2,
                format!("数据统计扩展（{}）", live.pipeline.observers.len()),
                None,
            ));

        for (idx, obs) in live.pipeline.observers.iter().enumerate() {
            let (st, status_desc) = match obs.circuit_state {
                ObserverCircuitState::Open => (Status::Error, "已暂停"),
                ObserverCircuitState::HalfOpen => (Status::Warn, "恢复中"),
                ObserverCircuitState::Closed | _ => {
                    if !obs.active || !obs.enabled {
                        (Status::Idle, "未开启")
                    } else if obs.dropped_events > 0 {
                        (Status::Warn, "部分丢弃")
                    } else {
                        (Status::Ok, "运行正常")
                    }
                }
            };
            let flush_id = obs.plugin_id.clone();
            section =
                section.child(
                    div()
                        .pt(px(12.))
                        .border_t_1()
                        .border_color(c(p.outline_variant()))
                        .flex()
                        .justify_between()
                        .items_center()
                        .gap(px(16.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(3.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .child(text(
                                            type_scale::BODY,
                                            p.text_primary,
                                            obs.plugin_id.clone(),
                                        ))
                                        .child(status_pill(p, st, status_desc)),
                                )
                                .child(
                                    text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        format!(
                                            "已上报 {} 条 · 待发送 {} · 丢弃 {}",
                                            obs.delivered_events,
                                            obs.queued,
                                            obs.dropped_events + obs.circuit_open_drops
                                        ),
                                    )
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(10.))
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "obs-flush-{}",
                                        obs.plugin_id
                                    )))
                                    .label("立即同步")
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(live) = &this.live {
                                            let _ = live.tx.send(Command::FlushObserver {
                                                id: flush_id.clone(),
                                            });
                                        }
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    Switch::new(SharedString::from(format!(
                                        "obs-switch-{}",
                                        obs.plugin_id
                                    )))
                                    .checked(obs.enabled)
                                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                        if let Some(live) = &this.live {
                                            let mut cfg = pipeline_status_to_config(&live.pipeline);
                                            if let Some(item) = cfg.observers.get_mut(idx) {
                                                item.enabled = *checked;
                                                let _ = live.tx.send(Command::SavePipeline(cfg));
                                            }
                                        }
                                        cx.notify();
                                    })),
                                ),
                        ),
                );
        }
        section.into_any_element()
    }

    // ------------------------------------------------------------------ 2. 请求记录 (PageId::Requests)

    #[inline(never)]
    fn live_requests_page(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let req_filter = REQUEST_FILTER.with(Cell::get);

        let filtered_traces: Vec<&TraceRow> = live
            .traces
            .iter()
            .filter(|t| match req_filter {
                1 => t.kind != "mcp",
                2 => t.kind == "mcp",
                3 => t.status >= 400 || t.error_summary.is_some(),
                _ => true,
            })
            .collect();

        let filter_ctrl = self.segmented(
            "requests-filter",
            &[
                format!("全部 ({})", live.traces.len()),
                "模型对话".to_string(),
                "工具调用".to_string(),
                "异常".to_string(),
            ],
            req_filter,
            |_this, i, _, _| {
                REQUEST_FILTER.with(|c| c.set(i));
            },
            cx,
        );

        let header = page_header_bar(
            p,
            "请求记录",
            Some("点击任意一条请求，在右侧查看完整模型路由、Token 明细与转发路径".into()),
            Some(filter_ctrl.into_any_element()),
        )
        .flex_shrink_0();

        let selected_trace = live
            .selected_trace_id
            .as_deref()
            .and_then(|id| live.traces.iter().find(|t| t.request_id == id));

        let list_body: AnyElement = if filtered_traces.is_empty() {
            empty_state_card(
                p,
                IconName::FileText,
                if live.traces.is_empty() {
                    "暂无请求记录"
                } else {
                    "当前筛选下暂无匹配请求"
                },
                if live.traces.is_empty() {
                    "当 AI 工具通过 ZenPie 发起对话或工具调用时，记录会实时出现在这里。"
                } else {
                    "切换上方筛选条件即可查看其余请求记录。"
                },
                None,
            )
            .flex_shrink_0()
            .into_any_element()
        } else {
            let mut list = requests_list_section(p);
            for (idx, trace) in filtered_traces.iter().take(120).enumerate() {
                let selected = live.selected_trace_id.as_deref() == Some(trace.request_id.as_str());
                list = list.child(self.request_compact_row(idx, trace, selected, cx));
            }
            list.into_any_element()
        };

        let flow_hero = div()
            .w_full()
            .flex_shrink_0()
            .child(self.live_flow_canvas(live, cx));

        let left_main = self
            .padded()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .gap(px(14.))
            .child(header)
            .child(
                requests_scroll_column("live-requests-scroll")
                    .gap(px(14.))
                    .child(flow_hero)
                    .child(list_body),
            );

        div()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .child(left_main)
            .when_some(selected_trace, |d, trace| {
                d.child(self.request_detail_sheet(trace, cx))
            })
            .into_any_element()
    }

    #[inline(never)]
    fn request_compact_row(
        &self,
        idx: usize,
        t: &TraceRow,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let req_id = t.request_id.clone();
        let st = trace_status_kind(t);
        let hover_bg = state_layer_hover(p, selected);
        let swapped = trace_model_callout(t);

        // Line 1 left: status dot + requested model (+ amber swap callout if swapped) + provider + thinking effort.
        let mut line1_left = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(dot(p, st))
            .child(
                text(
                    type_scale::BODY,
                    if selected {
                        p.on_primary_container()
                    } else {
                        p.text_primary
                    },
                    if t.kind == "mcp" {
                        format!("MCP · {}", t.target)
                    } else {
                        t.target.clone()
                    },
                )
                .font_weight(weight(600))
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis(),
            );

        if let Some(actual_or_served) = swapped {
            line1_left = line1_left.child(
                div()
                    .flex_none()
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(5.))
                    .bg(c(p.warn).opacity(if p.is_dark() { 0.18 } else { 0.12 }))
                    .child(
                        div()
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(500))
                            .text_color(c(p.warn))
                            .whitespace_nowrap()
                            .child(format!("→ {actual_or_served}")),
                    ),
            );
        }

        if !t.provider.is_empty() && t.provider != "—" {
            line1_left = line1_left.child(
                text(
                    type_scale::SUB,
                    if selected {
                        p.on_primary_container()
                    } else {
                        p.text_secondary
                    },
                    t.provider.clone(),
                )
                .flex_none()
                .whitespace_nowrap(),
            );
        }

        if let Some(effort) = t
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            line1_left = line1_left.child(
                text(
                    type_scale::SUB,
                    if selected {
                        p.on_primary_container()
                    } else {
                        p.accent_text()
                    },
                    format!("思考: {}", format_effort_label(effort)),
                )
                .flex_none()
                .whitespace_nowrap(),
            );
        }

        // Line 1 right: total latency · tok/s + HTTP status + chevron ›.
        let latency_tps = match trace_output_tps(t) {
            Some(tps) => format!("{} · {:.0} tok/s", format_duration_ms(t.total_ms), tps),
            None => format_duration_ms(t.total_ms),
        };
        let status_fg = if (200..300).contains(&t.status) {
            p.ok
        } else if t.status >= 500 {
            p.error
        } else if t.status >= 400 {
            p.warn
        } else {
            p.text_secondary
        };

        let line1_right = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .text_size(scaled_rem(12.))
                    .font_weight(weight(500))
                    .text_color(c(if selected {
                        p.on_primary_container()
                    } else {
                        p.text_primary
                    }))
                    .whitespace_nowrap()
                    .child(latency_tps),
            )
            .child(
                div()
                    .px(px(7.))
                    .py(px(1.))
                    .rounded_full()
                    .bg(c(status_fg).opacity(if p.is_dark() { 0.16 } else { 0.10 }))
                    .child(
                        div()
                            .text_size(scaled_rem(12.))
                            .font_weight(weight(600))
                            .text_color(c(status_fg))
                            .whitespace_nowrap()
                            .child(t.status.to_string()),
                    ),
            )
            .child(
                Icon::new(IconName::ChevronRight)
                    .size(px(14.))
                    .text_color(c(p.text_tertiary())),
            );

        // Line 2 (calm secondary metadata): timestamp · AI tool · protocol · tokens (+ reasoning) · cache hit % · TTFT.
        let mut meta_parts: Vec<String> = Vec::new();
        if let Some(hms) = format_timestamp_hms(t.started_at_ms) {
            meta_parts.push(hms);
        }
        if !t.agent.trim().is_empty() {
            meta_parts.push(t.agent.clone());
        }
        if let Some(proto) = format_trace_protocol(t) {
            meta_parts.push(proto);
        }
        if t.input_tokens.is_some() || t.output_tokens.is_some() {
            let mut tok = format!(
                "{} 入 / {} 出",
                t.input_tokens
                    .map_or_else(|| "0".into(), format_token_count),
                t.output_tokens
                    .map_or_else(|| "0".into(), format_token_count)
            );
            if let Some(r) = t.reasoning_tokens.filter(|&v| v > 0) {
                tok.push_str(&format!("（含 {} 思考）", format_token_count(r)));
            } else if t.reasoning_observed {
                tok.push_str("（含思考）");
            }
            meta_parts.push(tok);
        }
        if let Some(pct) = trace_cache_hit_pct(t) {
            meta_parts.push(format!("缓存 {pct}%"));
        }
        if let Some(ttft) = t.ttft_ms {
            meta_parts.push(format!("首字 {}", format_duration_ms(ttft)));
        }

        div()
            .id(SharedString::from(format!(
                "req-row-{idx}-{}",
                t.request_id
            )))
            .flex_shrink_0()
            .min_h(px(56.))
            .px(px(16.))
            .py(px(10.))
            .when(idx > 0, |d| {
                d.border_t_1().border_color(c(p.outline_variant()))
            })
            .when(selected, |d| {
                d.bg(c(p.primary_container()).opacity(if p.is_dark() { 0.55 } else { 0.62 }))
            })
            .hover(move |d| d.bg(hover_bg))
            .cursor_pointer()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(4.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(line1_left)
                    .child(line1_right),
            )
            .when(!meta_parts.is_empty(), |d| {
                d.child(
                    div().pl(px(15.)).child(
                        mono(
                            if selected {
                                p.on_primary_container()
                            } else {
                                p.text_secondary
                            },
                            meta_parts.join("  ·  "),
                            cx,
                        )
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                    ),
                )
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.select_trace(Some(req_id.clone()), cx);
            }))
            .into_any_element()
    }

    #[inline(never)]
    fn request_detail_sheet(&self, t: &TraceRow, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let hide_accounts = self.hide_accounts();
        let st = trace_status_kind(t);
        let req_id_copy = t.request_id.clone();

        let status_label = if (200..300).contains(&t.status) {
            format!("{} 成功", t.status)
        } else if t.status == 429 {
            "429 触发限流".into()
        } else if t.status == 499 {
            "499 已取消".into()
        } else if t.status >= 500 {
            format!("{} 服务异常", t.status)
        } else if t.status >= 400 {
            format!("{} 请求失败", t.status)
        } else {
            t.status.to_string()
        };

        let ts_label =
            format_timestamp_full(t.started_at_ms).unwrap_or_else(|| "时间未记录".to_string());

        let header = div()
            .flex_shrink_0()
            .px(px(20.))
            .py(px(16.))
            .border_b_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                text(type_scale::GROUP, p.text_primary, t.target.clone())
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            )
                            .child(status_pill(p, st, status_label)),
                    )
                    .child(
                        div()
                            .id("req-detail-close")
                            .flex_none()
                            .size(px(28.))
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|d| d.bg(state_layer_hover(p, false)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Close)
                                    .size(px(15.))
                                    .text_color(c(p.text_secondary)),
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.select_trace(None, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(text(type_scale::SUB, p.text_secondary, ts_label))
                    .child(
                        Button::new("req-copy-id")
                            .label("复制请求编号")
                            .icon(IconName::Copy)
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    req_id_copy.clone(),
                                ));
                                if let Some(live) = &mut this.live {
                                    live.message = Some("已复制请求编号到剪贴板".into());
                                }
                                cx.notify();
                            })),
                    ),
            );

        // Section 1: 模型与路由 (2-col KV grid).
        let agent_key_val = match &t.key_id {
            Some(kid) if !kid.trim().is_empty() => {
                format!("{} · {}", t.agent, mask_account(kid, hide_accounts))
            }
            _ => t.agent.clone(),
        };
        let actual_val = t
            .actual_model
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("与请求模型一致")
            .to_string();
        let actual_changed = t
            .actual_model
            .as_deref()
            .is_some_and(|m| !m.trim().is_empty() && m != t.target);

        let served_changed = t.served_model.as_deref().is_some_and(|m| {
            !m.trim().is_empty() && m != t.actual_model.as_deref().unwrap_or(t.target.as_str())
        });
        let served_val = match t.served_model.as_deref().filter(|s| !s.trim().is_empty()) {
            Some(m) if served_changed => format!("{m}（与目标不一致）"),
            Some(m) => m.to_string(),
            None => "—".into(),
        };

        let effort_val = match t
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(e) => format_effort_label(e),
            None => "未指定 / 默认".into(),
        };

        let proto_val = match format_trace_protocol(t) {
            Some(s) if t.translated => format!("{s}（自动转换）"),
            Some(s) => s,
            None => "—".into(),
        };

        let stop_val = t
            .stop_reason
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(format_stop_reason)
            .unwrap_or_else(|| "—".into());

        let kv_cell = |label: &'static str, value: String, value_color: u32, is_mono: bool| {
            div()
                .w(px(214.))
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(text(type_scale::SUB, p.text_secondary, label))
                .child(if is_mono {
                    mono(value_color, value, cx)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                } else {
                    text(type_scale::BODY, value_color, value)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                })
        };

        let mut routing_section = tonal_section(p)
            .flex_shrink_0()
            .p(px(16.))
            .gap(px(12.))
            .child(text(type_scale::GROUP, p.text_primary, "模型与路由"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(12.))
                    .child(kv_cell(
                        "AI 工具 / 密钥",
                        agent_key_val,
                        p.text_primary,
                        false,
                    ))
                    .child(kv_cell(
                        "模型供应商",
                        t.provider.clone(),
                        p.text_primary,
                        false,
                    ))
                    .child(kv_cell("请求模型", t.target.clone(), p.text_primary, true))
                    .child(kv_cell(
                        "实际路由模型",
                        actual_val,
                        if actual_changed {
                            p.warn
                        } else {
                            p.text_primary
                        },
                        true,
                    ))
                    .child(kv_cell(
                        "上游回传模型",
                        served_val,
                        if served_changed {
                            p.warn
                        } else {
                            p.text_primary
                        },
                        true,
                    ))
                    .child(kv_cell("思考强度", effort_val, p.text_primary, false))
                    .child(kv_cell("接口格式", proto_val, p.text_primary, false))
                    .child(kv_cell("结束原因", stop_val, p.text_primary, false)),
            )
            .child(
                div()
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(text(type_scale::SUB, p.text_secondary, "请求编号"))
                    .child(
                        mono(p.text_secondary, t.request_id.clone(), cx)
                            .overflow_hidden()
                            .text_ellipsis(),
                    ),
            );

        if !t.translation_warnings.is_empty() {
            routing_section = routing_section.child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(text(type_scale::SUB, p.warn, "格式转换提示"))
                    .children(
                        t.translation_warnings
                            .iter()
                            .map(|w| text(type_scale::SUB, p.text_secondary, format!("• {w}"))),
                    ),
            );
        }

        // Section 2: Token 与性能 (4 compact tonal tiles + summary line).
        let inp_str = t
            .input_tokens
            .map_or_else(|| "—".into(), format_token_count);
        let out_str = t
            .output_tokens
            .map_or_else(|| "—".into(), format_token_count);
        let reason_str = match t.reasoning_tokens {
            Some(v) if v > 0 => format_token_count(v),
            _ if t.reasoning_observed => "已触发".into(),
            _ => "—".into(),
        };
        let cache_pct_str = trace_cache_hit_pct(t)
            .map(|pct| format!("{pct}%"))
            .unwrap_or_else(|| "—".into());

        let mini_tile = |label: &'static str, val: String, fg: u32| {
            div()
                .flex_1()
                .min_w_0()
                .p(px(10.))
                .rounded(px(10.))
                .bg(c(p.surface_container_high()))
                .flex()
                .flex_col()
                .gap(px(3.))
                .child(text(type_scale::SUB, p.text_secondary, label))
                .child(
                    div()
                        .text_size(scaled_rem(16.))
                        .font_weight(weight(600))
                        .text_color(c(fg))
                        .whitespace_nowrap()
                        .child(val),
                )
        };

        let mut perf_parts = vec![
            format!(
                "缓存读取 {}",
                t.cache_read_tokens
                    .map_or_else(|| "0".into(), format_token_count)
            ),
            format!(
                "缓存写入 {}",
                t.cache_write_tokens
                    .map_or_else(|| "0".into(), format_token_count)
            ),
            format!(
                "首字延迟 {}",
                t.ttft_ms
                    .map(format_duration_ms)
                    .unwrap_or_else(|| "—".into())
            ),
            format!("总耗时 {}", format_duration_ms(t.total_ms)),
        ];
        if let Some(tps) = trace_output_tps(t) {
            perf_parts.push(format!("生成速度 {tps:.1} tok/s"));
        }

        let perf_section = tonal_section(p)
            .flex_shrink_0()
            .p(px(16.))
            .gap(px(12.))
            .child(text(type_scale::GROUP, p.text_primary, "Token 与性能"))
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(mini_tile("输入 Token", inp_str, p.text_primary))
                    .child(mini_tile("输出 Token", out_str, p.text_primary))
                    .child(mini_tile("思考 Token", reason_str, p.accent_text()))
                    .child(mini_tile(
                        "缓存命中",
                        cache_pct_str,
                        if trace_cache_hit_pct(t).is_some() {
                            p.ok
                        } else {
                            p.text_primary
                        },
                    )),
            )
            .child(text(
                type_scale::SUB,
                p.text_secondary,
                perf_parts.join(" · "),
            ));

        // Section 3: 转发路径 (Hops vertical timeline).
        let mut hops_section = tonal_section(p)
            .flex_shrink_0()
            .p(px(16.))
            .gap(px(10.))
            .child(text(type_scale::GROUP, p.text_primary, "转发路径"));

        if t.hops.is_empty() {
            let chain_text = if t.chain.trim().is_empty() {
                "单步直接处理".to_string()
            } else {
                t.chain.clone()
            };
            hops_section = hops_section.child(text(type_scale::SUB, p.text_secondary, chain_text));
        } else {
            let mut timeline = div().flex().flex_col();
            let count = t.hops.len();
            for (idx, hop) in t.hops.iter().enumerate() {
                timeline = timeline.child(self.trace_hop_step(hop, idx + 1 == count, cx));
            }
            hops_section = hops_section.child(timeline);
        }

        // Section 4: 错误诊断 (only when failed).
        let error_section = (t.status >= 400 || t.error_summary.is_some()).then(|| {
            let summary = t
                .error_summary
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("上游返回异常状态，请检查上方转发路径中的失败步骤或查看运行日志。");
            let mut box_el = div()
                .flex_shrink_0()
                .p(px(14.))
                .rounded(px(12.))
                .bg(c(p.error).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .size(px(15.))
                                .text_color(c(p.error)),
                        )
                        .child(text(type_scale::GROUP, p.error, "错误诊断")),
                )
                .child(text(type_scale::BODY, p.text_primary, summary.to_string()));

            for hop in t.hops.iter().filter(|h| h.outcome == "failed") {
                if let Some(detail) = hop.detail.as_deref().filter(|s| !s.trim().is_empty()) {
                    let who = hop
                        .provider
                        .as_deref()
                        .or(hop.peer_id.as_deref())
                        .or(hop.plugin.as_deref())
                        .unwrap_or("上游");
                    box_el = box_el.child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!("{who}：{detail}"),
                    ));
                }
            }
            box_el
        });

        let body = requests_scroll_column("req-detail-scroll")
            .px(px(20.))
            .py(px(16.))
            .gap(px(14.))
            .child(routing_section)
            .child(perf_section)
            .child(hops_section)
            .when_some(error_section, |d, err| d.child(err));

        let panel = div()
            .w(px(520.))
            .flex_none()
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .bg(c(p.elevated).opacity(p.elevated_alpha))
            .border_l_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .flex_col()
            .child(header)
            .child(body);

        animate_sheet_enter(
            panel,
            SharedString::from(format!("req-detail-sheet-{}", t.request_id)),
            self.reduce_motion(),
        )
    }

    fn trace_hop_step(&self, hop: &TraceHop, is_last: bool, cx: &App) -> AnyElement {
        let p = self.palette();
        let (st, outcome_cn) = match hop.outcome.as_str() {
            "ok" => (Status::Ok, "成功"),
            "skipped" => (Status::Warn, "已跳过"),
            "blocked" => (Status::Warn, "已拦截"),
            "failed" => (Status::Error, "失败"),
            other => (Status::Idle, other),
        };
        let target_label = match hop.target.as_str() {
            "peer" => format!(
                "协同节点 · {}",
                hop.peer_id.as_deref().unwrap_or("未知节点")
            ),
            "mcp" => "MCP 工具".to_string(),
            _ => match (hop.provider.as_deref(), hop.plugin.as_deref()) {
                (Some(prov), Some(plug)) if prov != plug => format!("{prov} ({plug})"),
                (Some(prov), _) => prov.to_string(),
                (None, Some(plug)) => plug.to_string(),
                (None, None) => "模型供应商".into(),
            },
        };

        let mut right_meta = Vec::new();
        if let Some(code) = hop.status {
            right_meta.push(format!("HTTP {code}"));
        }
        right_meta.push(format_duration_ms(hop.latency_ms));

        let mut content = div()
            .flex_1()
            .min_w_0()
            .pb(px(if is_last { 2. } else { 12. }))
            .flex()
            .flex_col()
            .gap(px(3.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                text(type_scale::BODY, p.text_primary, target_label)
                                    .font_weight(weight(500))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            )
                            .child(status_pill(p, st, outcome_cn)),
                    )
                    .child(
                        mono(p.text_secondary, right_meta.join(" · "), cx)
                            .flex_none()
                            .whitespace_nowrap(),
                    ),
            );

        if let Some(model) = hop.model.as_deref().filter(|s| !s.trim().is_empty()) {
            let mut model_line = format!("模型：{model}");
            if hop.translated
                && let Some(up) = hop.upstream_protocol.as_deref()
            {
                model_line.push_str(&format!(" · 转换为 {}", format_protocol_name(up)));
            }
            content = content.child(mono(p.text_secondary, model_line, cx));
        }

        if let Some(detail) = hop.detail.as_deref().filter(|s| !s.trim().is_empty()) {
            content = content.child(text(type_scale::SUB, p.text_secondary, detail.to_string()));
        }

        if !hop.translation_warnings.is_empty() {
            content = content.child(text(
                type_scale::SUB,
                p.warn,
                format!("转换提示：{}", hop.translation_warnings.join("；")),
            ));
        }

        div()
            .flex()
            .gap(px(10.))
            .child(
                div()
                    .w(px(12.))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .items_center()
                    .child(div().mt(px(6.)).child(dot(p, st)))
                    .when(!is_last, |d| {
                        d.child(
                            div()
                                .flex_1()
                                .w(px(1.))
                                .my(px(4.))
                                .bg(c(p.outline_variant())),
                        )
                    }),
            )
            .child(content)
            .into_any_element()
    }

    // ------------------------------------------------------------------ 3. 运行日志 (PageId::Logs)

    #[inline(never)]
    fn live_logs_page(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = *self.palette();
        let view = {
            let mut slot = self.logs_view.borrow_mut();
            if let Some(existing) = slot.as_ref() {
                existing.clone()
            } else {
                let created = cx.new(|_| LogsWorkspaceView::new(p, live));
                *slot = Some(created.clone());
                created
            }
        };

        view.update(cx, |v, cx| {
            if v.sync(p, live) {
                cx.notify();
            }
        });

        self.padded()
            .min_h_0()
            .overflow_hidden()
            .child(view)
            .into_any_element()
    }
}

// ------------------------------------------------------------------ Structured & Plain Log Parsing

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ParsedLogLevel {
    Info,
    Warn,
    Error,
    Other,
}

impl ParsedLogLevel {
    pub(super) fn matches_filter(self, level_filter: usize) -> bool {
        match level_filter {
            1 => self == Self::Info,
            2 => self == Self::Warn,
            3 => self == Self::Error,
            _ => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParsedLogLine {
    pub(super) ts_hms: Option<String>,
    pub(super) level: ParsedLogLevel,
    pub(super) level_badge: Option<String>,
    pub(super) source: Option<String>,
    pub(super) message: String,
}

impl ParsedLogLine {
    pub(super) fn matches_query(&self, query_lower: &str) -> bool {
        if query_lower.is_empty() {
            return true;
        }
        self.message.to_lowercase().contains(query_lower)
            || self
                .source
                .as_deref()
                .is_some_and(|s| s.to_lowercase().contains(query_lower))
            || self
                .level_badge
                .as_deref()
                .is_some_and(|l| l.to_lowercase().contains(query_lower))
            || self
                .ts_hms
                .as_deref()
                .is_some_and(|t| t.to_lowercase().contains(query_lower))
    }
}

pub(super) fn format_log_ts_hms(ts: u64) -> Option<String> {
    if ts == 0 {
        return None;
    }
    let secs = if ts >= 1_000_000_000_000 {
        ts / 1_000
    } else {
        ts
    };
    let (_, _, _, h, m, s) = civil_from_unix_secs(secs);
    Some(format!("{h:02}:{m:02}:{s:02}"))
}

fn extract_hms_slice(raw: &str) -> Option<String> {
    let bytes = raw.trim().as_bytes();
    if bytes.len() >= 8
        && bytes[0].is_ascii_digit()
        && bytes[1].is_ascii_digit()
        && bytes[2] == b':'
        && bytes[3].is_ascii_digit()
        && bytes[4].is_ascii_digit()
        && bytes[5] == b':'
        && bytes[6].is_ascii_digit()
        && bytes[7].is_ascii_digit()
    {
        return Some(raw.trim()[..8].to_string());
    }
    None
}

fn parse_level_token(raw: &str) -> Option<(ParsedLogLevel, &'static str)> {
    let cleaned = raw
        .trim()
        .trim_matches(|ch: char| matches!(ch, ':' | '[' | ']'));
    if cleaned.eq_ignore_ascii_case("error")
        || cleaned.eq_ignore_ascii_case("err")
        || cleaned.eq_ignore_ascii_case("fatal")
    {
        Some((ParsedLogLevel::Error, "ERROR"))
    } else if cleaned.eq_ignore_ascii_case("warn") || cleaned.eq_ignore_ascii_case("warning") {
        Some((ParsedLogLevel::Warn, "WARN"))
    } else if cleaned.eq_ignore_ascii_case("info") {
        Some((ParsedLogLevel::Info, "INFO"))
    } else if cleaned.eq_ignore_ascii_case("debug") {
        Some((ParsedLogLevel::Other, "DEBUG"))
    } else if cleaned.eq_ignore_ascii_case("trace") {
        Some((ParsedLogLevel::Other, "TRACE"))
    } else {
        None
    }
}

fn combine_plugin_and_target(plugin: Option<&str>, target: Option<&str>) -> Option<String> {
    let p = plugin.map(str::trim).filter(|s| !s.is_empty());
    let t = target.map(str::trim).filter(|s| !s.is_empty());
    match (p, t) {
        (Some(p), Some(t)) if p != t => Some(format!("{p} · {t}")),
        (Some(p), _) => Some(p.to_string()),
        (None, Some(t)) => Some(t.to_string()),
        (None, None) => None,
    }
}

fn parse_jsonl_log_line(trimmed: &str) -> Option<ParsedLogLine> {
    if !trimmed.starts_with('{') {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(trimmed).ok()?;
    let obj = val.as_object()?;

    let ts_hms = obj
        .get("ts")
        .or_else(|| obj.get("timestamp"))
        .and_then(|v| match v {
            serde_json::Value::Number(n) => n.as_u64().and_then(format_log_ts_hms),
            serde_json::Value::String(s) => parse_iso8601_unix_secs(s)
                .and_then(format_log_ts_hms)
                .or_else(|| extract_hms_slice(s)),
            _ => None,
        });

    let (level, level_badge) = obj
        .get("level")
        .and_then(serde_json::Value::as_str)
        .and_then(parse_level_token)
        .map_or((ParsedLogLevel::Other, None), |(lvl, badge)| {
            (lvl, Some(badge.to_string()))
        });

    let source = combine_plugin_and_target(
        obj.get("plugin").and_then(serde_json::Value::as_str),
        obj.get("target").and_then(serde_json::Value::as_str),
    );

    let message = obj
        .get("message")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            obj.get("fields")
                .and_then(|f| f.get("message"))
                .and_then(serde_json::Value::as_str)
        })
        .map(ToString::to_string)
        .unwrap_or_else(|| trimmed.to_string());

    Some(ParsedLogLine {
        ts_hms,
        level,
        level_badge,
        source,
        message,
    })
}

fn split_first_ws_token(s: &str) -> Option<(&str, &str)> {
    let trimmed = s.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.find(char::is_whitespace) {
        Some(idx) => Some((&trimmed[..idx], trimmed[idx..].trim_start())),
        None => Some((trimmed, "")),
    }
}

pub(super) fn parse_single_log_line(
    raw: &str,
    inherited_level: Option<ParsedLogLevel>,
) -> ParsedLogLine {
    let trimmed = raw.trim();
    if let Some(jsonl) = parse_jsonl_log_line(trimmed) {
        return jsonl;
    }

    // Boot log prefix: `[boot 1700000000] message`
    if let Some(after_boot) = trimmed.strip_prefix("[boot ")
        && let Some((secs_str, rest)) = after_boot.split_once(']')
        && let Ok(secs) = secs_str.trim().parse::<u64>()
    {
        let msg = rest.trim();
        let lower = msg.to_ascii_lowercase();
        let (level, badge) = if lower.contains("error") || lower.contains("failed") {
            (ParsedLogLevel::Error, "ERROR")
        } else if lower.contains("warn") {
            (ParsedLogLevel::Warn, "WARN")
        } else {
            (ParsedLogLevel::Info, "INFO")
        };
        return ParsedLogLine {
            ts_hms: format_log_ts_hms(secs),
            level,
            level_badge: Some(badge.to_string()),
            source: Some("boot".to_string()),
            message: msg.to_string(),
        };
    }

    // Plain tracing line: `<ISO-8601> <LEVEL> <target>: <message>`
    // or `<YYYY-MM-DD> <HH:MM:SS...> <LEVEL> <target>: <message>`
    if let Some((tok1, rest1)) = split_first_ws_token(trimmed) {
        let mut ts_hms: Option<String> = None;
        let mut after_ts = trimmed;

        if let Some(secs) = parse_iso8601_unix_secs(tok1) {
            ts_hms = format_log_ts_hms(secs);
            after_ts = rest1;
        } else if let Some((tok2, rest2)) = split_first_ws_token(rest1) {
            let combined = format!("{tok1}T{tok2}");
            if let Some(secs) = parse_iso8601_unix_secs(&combined) {
                ts_hms = format_log_ts_hms(secs);
                after_ts = rest2;
            }
        }

        if let Some((lvl_tok, after_lvl)) = split_first_ws_token(after_ts)
            && let Some((level, badge)) = parse_level_token(lvl_tok)
        {
            let (source, message) = match after_lvl.split_once(": ") {
                Some((target, msg))
                    if !target.is_empty() && !target.contains(char::is_whitespace) =>
                {
                    (Some(target.to_string()), msg.to_string())
                }
                _ => (None, after_lvl.to_string()),
            };
            return ParsedLogLine {
                ts_hms,
                level,
                level_badge: Some(badge.to_string()),
                source,
                message,
            };
        }
    }

    // Indented continuation line (e.g. multi-line error detail / stack trace)
    let is_indented = raw.starts_with(' ') || raw.starts_with('\t');
    let fallback_level = if raw.contains(" ERROR ") || raw.contains("ERROR:") {
        ParsedLogLevel::Error
    } else if raw.contains(" WARN ") || raw.contains("WARN:") {
        ParsedLogLevel::Warn
    } else if raw.contains(" INFO ") || raw.contains("INFO:") {
        ParsedLogLevel::Info
    } else if is_indented {
        inherited_level.unwrap_or(ParsedLogLevel::Other)
    } else {
        ParsedLogLevel::Other
    };

    ParsedLogLine {
        ts_hms: None,
        level: fallback_level,
        level_badge: None,
        source: None,
        message: raw.to_string(),
    }
}

pub(super) fn parse_and_filter_log_tail(
    content: &str,
    level_filter: usize,
    query: &str,
) -> Vec<ParsedLogLine> {
    let q = query.trim().to_lowercase();
    let mut last_level: Option<ParsedLogLevel> = None;
    let mut out = Vec::new();
    for raw_line in content.lines() {
        let parsed = parse_single_log_line(raw_line, last_level);
        if parsed.level_badge.is_some() {
            last_level = Some(parsed.level);
        }
        if parsed.level.matches_filter(level_filter) && parsed.matches_query(&q) {
            out.push(parsed);
        }
    }
    out
}

// ------------------------------------------------------------------ Stateful Logs Workspace View

pub(super) struct LogsWorkspaceView {
    palette: Palette,
    tx: UnboundedSender<Command>,
    mode: usize,
    level_filter: usize,
    search_input: Option<Entity<InputState>>,
    _search_sub: Option<Subscription>,
    sse_connected: bool,
    logs: Vec<LogEntry>,
    log_files: Vec<LogFileInfo>,
    selected_log_file: Option<String>,
    pending_tail_file: Option<String>,
    prev_live_tail_loading: bool,
    log_tail_content: String,
    log_tail_loading: bool,
    copied_tail: bool,
}

impl LogsWorkspaceView {
    fn new(palette: Palette, live: &LiveMatrix) -> Self {
        Self {
            palette,
            tx: live.tx.clone(),
            mode: 0,
            level_filter: live.log_filter,
            search_input: None,
            _search_sub: None,
            sse_connected: live.sse_connected,
            logs: live.logs.clone(),
            log_files: live.log_files.clone(),
            selected_log_file: live.selected_log_file.clone(),
            pending_tail_file: None,
            prev_live_tail_loading: live.log_tail_loading,
            log_tail_content: live.log_tail_content.clone(),
            log_tail_loading: live.log_tail_loading,
            copied_tail: false,
        }
    }

    fn sync(&mut self, palette: Palette, live: &LiveMatrix) -> bool {
        self.tx = live.tx.clone();
        let mut changed = false;
        if self.palette != palette {
            self.palette = palette;
            changed = true;
        }
        if self.sse_connected != live.sse_connected {
            self.sse_connected = live.sse_connected;
            changed = true;
        }
        if self.logs != live.logs {
            self.logs = live.logs.clone();
            changed = true;
        }
        if self.log_files != live.log_files {
            self.log_files = live.log_files.clone();
            changed = true;
        }

        if self.selected_log_file.is_none() && live.selected_log_file.is_some() {
            self.selected_log_file = live.selected_log_file.clone();
            self.log_tail_content = live.log_tail_content.clone();
            self.log_tail_loading = live.log_tail_loading;
            changed = true;
        } else if self.selected_log_file.is_some()
            && self.selected_log_file == live.selected_log_file
        {
            self.pending_tail_file = None;
            if self.log_tail_content != live.log_tail_content {
                self.log_tail_content = live.log_tail_content.clone();
                changed = true;
            }
            if self.log_tail_loading != live.log_tail_loading {
                self.log_tail_loading = live.log_tail_loading;
                changed = true;
            }
        } else if self.pending_tail_file.is_some()
            && self.prev_live_tail_loading
            && !live.log_tail_loading
        {
            // Tail request finished with an error before changing `live.selected_log_file`;
            // preserve local file selection while clearing the in-flight spinner.
            self.pending_tail_file = None;
            if self.log_tail_loading {
                self.log_tail_loading = false;
                changed = true;
            }
        }
        self.prev_live_tail_loading = live.log_tail_loading;
        changed
    }

    fn ensure_search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_input.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("搜索模块、关键词或错误信息…"));
            let sub = cx.subscribe_in(&input, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
            self.search_input = Some(input);
            self._search_sub = Some(sub);
        }
    }

    fn mode_segment(&self, cx: &mut Context<Self>) -> Div {
        let p = &self.palette;
        let hover_bg = state_layer_hover(p, false);
        let options = [
            format!("实时运行日志 ({})", self.logs.len()),
            if self.log_files.is_empty() {
                "本地日志文件".to_string()
            } else {
                format!("本地日志文件 ({})", self.log_files.len())
            },
        ];

        let mut track = div()
            .flex()
            .p(px(3.))
            .gap(px(2.))
            .rounded_full()
            .bg(c(p.segment_track()));
        for (i, label) in options.into_iter().enumerate() {
            let active = self.mode == i;
            let fg = if active {
                p.on_primary_container()
            } else {
                p.text_secondary
            };
            track = track.child(
                div()
                    .debug_selector(move || format!("logs-mode-{i}"))
                    .id(SharedString::from(format!("logs-mode-{i}")))
                    .h(px(28.))
                    .px(px(14.))
                    .rounded_full()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .when(active, |d| d.bg(c(p.primary_container())))
                    .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                    .child(
                        text(type_scale::SUB, fg, label)
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.mode = i;
                        if i == 1 {
                            let _ = this.tx.send(Command::LoadLogFiles);
                            if let Some(file) = this
                                .selected_log_file
                                .clone()
                                .or_else(|| this.log_files.first().map(|f| f.name.clone()))
                            {
                                this.selected_log_file = Some(file.clone());
                                this.pending_tail_file = Some(file.clone());
                                this.log_tail_loading = true;
                                let _ = this.tx.send(Command::LoadLogTail { file, lines: 300 });
                            }
                        }
                        cx.notify();
                    })),
            );
        }
        div().flex().child(track)
    }

    fn level_segment(&self, cx: &mut Context<Self>) -> Div {
        let p = &self.palette;
        let hover_bg = state_layer_hover(p, false);
        let options = ["全部", "Info", "Warn", "Error"];

        let mut track = div()
            .flex()
            .p(px(3.))
            .gap(px(2.))
            .rounded_full()
            .bg(c(p.segment_track()));
        for (i, label) in options.into_iter().enumerate() {
            let active = self.level_filter == i;
            let fg = if active {
                p.on_primary_container()
            } else {
                p.text_secondary
            };
            track = track.child(
                div()
                    .debug_selector(move || format!("logs-level-{i}"))
                    .id(SharedString::from(format!("logs-level-{i}")))
                    .h(px(28.))
                    .px(px(12.))
                    .rounded_full()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .when(active, |d| d.bg(c(p.primary_container())))
                    .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                    .child(
                        text(type_scale::SUB, fg, label)
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.level_filter = i;
                        cx.notify();
                    })),
            );
        }
        div().flex().child(track)
    }

    fn render_live_stream(&self, query: &str, cx: &App) -> AnyElement {
        let p = &self.palette;
        let q = query.trim().to_lowercase();
        let filtered: Vec<&LogEntry> = self
            .logs
            .iter()
            .filter(|l| match self.level_filter {
                1 => l.level.eq_ignore_ascii_case("info"),
                2 => {
                    l.level.eq_ignore_ascii_case("warn") || l.level.eq_ignore_ascii_case("warning")
                }
                3 => l.level.eq_ignore_ascii_case("error") || l.level.eq_ignore_ascii_case("err"),
                _ => true,
            })
            .filter(|l| {
                if q.is_empty() {
                    return true;
                }
                let ts_str = format_log_ts_hms(l.ts).unwrap_or_default();
                l.plugin.to_lowercase().contains(&q)
                    || l.target.to_lowercase().contains(&q)
                    || l.message.to_lowercase().contains(&q)
                    || ts_str.contains(&q)
            })
            .take(200)
            .collect();

        if filtered.is_empty() {
            return empty_state_card(
                p,
                IconName::SquareTerminal,
                if self.logs.is_empty() {
                    "暂无实时日志"
                } else {
                    "没有符合筛选条件的日志"
                },
                "可调整日志级别或清空搜索关键词，也可以切换到「本地日志文件」查看历史记录。",
                None,
            )
            .flex_shrink_0()
            .into_any_element();
        }

        let mut list = requests_list_section(p);
        for (idx, entry) in filtered.into_iter().enumerate() {
            let level_upper = entry.level.to_ascii_uppercase();
            let st = match level_upper.as_str() {
                "ERROR" | "ERR" => Status::Error,
                "WARN" | "WARNING" => Status::Warn,
                "INFO" => Status::Ok,
                _ => Status::Idle,
            };
            let level_label = match level_upper.as_str() {
                "ERROR" | "ERR" => "Error",
                "WARN" | "WARNING" => "Warn",
                "INFO" => "Info",
                other => other,
            };
            let msg_color = match st {
                Status::Error => p.error,
                Status::Warn => p.warn,
                _ => p.text_primary,
            };
            let ts_label = format_log_ts_hms(entry.ts).unwrap_or_else(|| "--:--:--".into());
            let source_tag = if entry.target.trim().is_empty() || entry.target == entry.plugin {
                entry.plugin.clone()
            } else {
                format!("{} · {}", entry.plugin, entry.target)
            };
            list = list.child(
                div()
                    .flex_shrink_0()
                    .px(px(14.))
                    .py(px(9.))
                    .when(idx > 0, |d| {
                        d.border_t_1().border_color(c(p.outline_variant()))
                    })
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .child(
                        div()
                            .w(px(64.))
                            .flex_none()
                            .pt(px(2.))
                            .child(mono(p.text_tertiary(), ts_label, cx).whitespace_nowrap()),
                    )
                    .child(
                        div()
                            .w(px(64.))
                            .flex_none()
                            .child(status_pill(p, st, level_label)),
                    )
                    .child(
                        div().w(px(180.)).flex_none().overflow_hidden().child(
                            mono(p.text_secondary, source_tag, cx)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                        ),
                    )
                    .child(div().flex_1().min_w_0().child(mono(
                        msg_color,
                        entry.message.clone(),
                        cx,
                    ))),
            );
        }

        requests_scroll_column("live-logs-stream-scroll")
            .child(list)
            .into_any_element()
    }

    fn render_file_browser(&self, query: &str, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let hover_bg = state_layer_hover(p, false);

        let mut file_list = tonal_section(p)
            .w(px(272.))
            .flex_none()
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(14.))
                    .py(px(12.))
                    .border_b_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(text(type_scale::SUB, p.text_secondary, "~/.zenpie/logs/"))
                    .child(
                        Button::new("logs-files-reload")
                            .icon(IconName::RefreshCw)
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                let _ = this.tx.send(Command::LoadLogFiles);
                                cx.notify();
                            })),
                    ),
            );

        let mut files_scroll = requests_scroll_column("logs-file-list-scroll").pb(px(12.));
        if self.log_files.is_empty() {
            files_scroll = files_scroll.p(px(16.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "未发现本地日志文件，可点击右上角刷新或打开日志目录。",
            ));
        } else {
            for (idx, file) in self.log_files.iter().enumerate() {
                let selected = self.selected_log_file.as_deref() == Some(file.name.as_str());
                let fname = file.name.clone();
                files_scroll = files_scroll.child(
                    div()
                        .debug_selector(move || format!("log-file-{idx}"))
                        .id(SharedString::from(format!("log-file-{idx}")))
                        .flex_shrink_0()
                        .px(px(14.))
                        .py(px(10.))
                        .when(idx > 0, |d| {
                            d.border_t_1().border_color(c(p.outline_variant()))
                        })
                        .when(selected, |d| d.bg(c(p.primary_container())))
                        .when(!selected, move |d| d.hover(move |h| h.bg(hover_bg)))
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            mono(
                                if selected {
                                    p.on_primary_container()
                                } else {
                                    p.text_primary
                                },
                                file.name.clone(),
                                cx,
                            )
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                        )
                        .child(text(
                            type_scale::SUB,
                            if selected {
                                p.on_primary_container()
                            } else {
                                p.text_secondary
                            },
                            format!(
                                "{} · {}",
                                format_bytes(file.size_bytes),
                                format_unix_secs_short(file.modified_at)
                            ),
                        ))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.selected_log_file = Some(fname.clone());
                            this.pending_tail_file = Some(fname.clone());
                            this.log_tail_loading = true;
                            this.log_tail_content.clear();
                            this.copied_tail = false;
                            let _ = this.tx.send(Command::LoadLogTail {
                                file: fname.clone(),
                                lines: 300,
                            });
                            cx.notify();
                        })),
                );
            }
        }
        file_list = file_list.child(files_scroll);

        // Right tail pane
        let selected_name = self.selected_log_file.clone();
        let visible_lines =
            parse_and_filter_log_tail(&self.log_tail_content, self.level_filter, query);

        let tail_header = div()
            .flex_shrink_0()
            .px(px(16.))
            .py(px(10.))
            .border_b_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        mono(
                            p.text_primary,
                            selected_name
                                .clone()
                                .unwrap_or_else(|| "请选择左侧日志文件".into()),
                            cx,
                        )
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                    )
                    .when(!self.log_tail_loading && selected_name.is_some(), |d| {
                        d.child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            format!("· {} 行", visible_lines.len()),
                        ))
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .when_some(selected_name.clone(), |d, fname| {
                        d.child(
                            Button::new("log-tail-refresh")
                                .label(if self.log_tail_loading {
                                    "读取中…"
                                } else {
                                    "刷新"
                                })
                                .icon(IconName::RefreshCw)
                                .outline()
                                .compact()
                                .disabled(self.log_tail_loading)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.pending_tail_file = Some(fname.clone());
                                    this.log_tail_loading = true;
                                    let _ = this.tx.send(Command::LoadLogTail {
                                        file: fname.clone(),
                                        lines: 300,
                                    });
                                    cx.notify();
                                })),
                        )
                    })
                    .when(!self.log_tail_content.is_empty(), |d| {
                        d.child(
                            Button::new("log-tail-copy")
                                .label(if self.copied_tail {
                                    "已复制"
                                } else {
                                    "复制"
                                })
                                .icon(if self.copied_tail {
                                    IconName::Check
                                } else {
                                    IconName::Copy
                                })
                                .ghost()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        this.log_tail_content.clone(),
                                    ));
                                    this.copied_tail = true;
                                    cx.notify();
                                })),
                        )
                    }),
            );

        let mut tail_body = requests_scroll_column("logs-tail-content-scroll")
            .px(px(16.))
            .py(px(12.))
            .gap(px(4.));

        if self.log_tail_loading {
            tail_body = tail_body.child(text(
                type_scale::SUB,
                p.text_secondary,
                "正在读取日志尾部内容…",
            ));
        } else if selected_name.is_none() {
            tail_body = tail_body.child(text(
                type_scale::SUB,
                p.text_secondary,
                "点击左侧任意日志文件（如本地服务日志或桌面端日志）即可预览最近 300 行内容。",
            ));
        } else if visible_lines.is_empty() {
            tail_body = tail_body.child(text(
                type_scale::SUB,
                p.text_secondary,
                if self.log_tail_content.trim().is_empty() {
                    "该日志文件当前为空。"
                } else {
                    "没有符合当前级别或搜索关键词的日志行。"
                },
            ));
        } else {
            for line in visible_lines {
                let (badge_color, msg_color) = match line.level {
                    ParsedLogLevel::Error => (p.error, p.error),
                    ParsedLogLevel::Warn => (p.warn, p.warn),
                    ParsedLogLevel::Info => (p.accent_text(), p.text_primary),
                    ParsedLogLevel::Other => (p.text_tertiary(), p.text_primary),
                };
                if line.ts_hms.is_some() || line.level_badge.is_some() || line.source.is_some() {
                    let mut row = div().flex_shrink_0().flex().items_start().gap(px(8.));
                    if let Some(ts) = line.ts_hms {
                        row = row.child(
                            div()
                                .w(px(62.))
                                .flex_none()
                                .child(mono(p.text_tertiary(), ts, cx).whitespace_nowrap()),
                        );
                    }
                    if let Some(badge) = line.level_badge {
                        row = row.child(
                            div().w(px(46.)).flex_none().child(
                                mono(badge_color, badge, cx)
                                    .font_weight(weight(600))
                                    .whitespace_nowrap(),
                            ),
                        );
                    }
                    if let Some(src) = line.source {
                        row = row.child(
                            div().max_w(px(180.)).flex_none().overflow_hidden().child(
                                mono(p.text_secondary, src, cx)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            ),
                        );
                    }
                    row = row.child(div().flex_1().min_w_0().child(mono(
                        msg_color,
                        line.message,
                        cx,
                    )));
                    tail_body = tail_body.child(row);
                } else {
                    tail_body = tail_body.child(mono(msg_color, line.message, cx).flex_shrink_0());
                }
            }
        }

        let tail_pane = tonal_section(p)
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .child(tail_header)
            .child(tail_body);

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .gap(px(12.))
            .child(file_list)
            .child(tail_pane)
            .into_any_element()
    }
}

impl Render for LogsWorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_search_input(window, cx);
        let p = self.palette;
        let query = self
            .search_input
            .as_ref()
            .map(|inp| inp.read(cx).value().to_string())
            .unwrap_or_default();

        let status_el = if self.sse_connected {
            status_pill(&p, Status::Ok, "实时同步中")
        } else {
            status_pill(&p, Status::Warn, "重新连接中")
        };

        let header = page_header_bar(
            &p,
            "运行日志",
            Some("查看本地服务实时日志流，或浏览保存于本机的历史日志文件".into()),
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(status_el)
                    .child(
                        div().debug_selector(|| "logs-open-dir".to_string()).child(
                            Button::new("logs-open-dir")
                                .label("打开日志文件夹")
                                .icon(IconName::HardDrive)
                                .outline()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let _ = this.tx.send(Command::OpenLogsDir);
                                    cx.notify();
                                })),
                        ),
                    )
                    .into_any_element(),
            ),
        );

        let mut toolbar = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(self.mode_segment(cx));

        let mut right_tools = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(self.level_segment(cx));
        if let Some(search) = &self.search_input {
            right_tools = right_tools.child(
                div()
                    .debug_selector(|| "logs-search-bar".to_string())
                    .w(px(240.))
                    .child(Input::new(search)),
            );
        }
        toolbar = toolbar.child(right_tools);

        let body = if self.mode == 0 {
            self.render_live_stream(&query, cx)
        } else {
            self.render_file_browser(&query, cx)
        };

        div()
            .flex_1()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(header.flex_shrink_0())
            .child(toolbar.flex_shrink_0())
            .child(section_divider(&p).flex_shrink_0())
            .child(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn quota_helpers_hide_unsupported_and_unconfigured_and_format_windows() {
        let resp = ProviderQuotaResponse {
            fetched_at: 1_700_000_000,
            entries: vec![
                ProviderQuotaEntry {
                    plugin_id: "provider-zenmux".into(),
                    provider_id: "zenmux".into(),
                    label: "ZenMux".into(),
                    status: ProviderQuotaStatus::Ok,
                    quota: Some(ProviderQuotaSnapshot {
                        display: Some("$12.3456".into()),
                        unit: Some("Flows".into()),
                        windows: vec![
                            ProviderQuotaWindow {
                                name: "5 小时".into(),
                                used: Some(300.0),
                                limit: Some(1000.0),
                                usage_percent: Some(30.0),
                                resets_at: Some("2026-12-09T12:00:00Z".into()),
                                remaining_resets: Some(2),
                                ..Default::default()
                            },
                            ProviderQuotaWindow {
                                name: "月度上限".into(),
                                used: None,
                                limit: Some(20000.0),
                                usage_percent: None,
                                resets_at: None,
                                remaining_resets: None,
                                ..Default::default()
                            },
                            ProviderQuotaWindow {
                                name: "Video · 24 hours".into(),
                                used: Some(10.0),
                                limit: Some(10.0),
                                usage_percent: Some(100.0),
                                unit: Some("videos".into()),
                                aside: true,
                                ..Default::default()
                            },
                        ],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                ProviderQuotaEntry {
                    plugin_id: "provider-minimax".into(),
                    provider_id: "minimax-global".into(),
                    label: "MiniMax Global".into(),
                    status: ProviderQuotaStatus::Unconfigured,
                    ..Default::default()
                },
                ProviderQuotaEntry {
                    plugin_id: "provider-std".into(),
                    provider_id: "openai".into(),
                    label: "OpenAI".into(),
                    status: ProviderQuotaStatus::Unsupported,
                    ..Default::default()
                },
            ],
        };
        let visible = visible_quota_entries(&resp);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].plugin_id, "provider-zenmux");

        let snap = visible[0].quota.as_ref().expect("snapshot");
        assert_eq!(format_quota_balance(snap).as_deref(), Some("$12.3456"));
        assert_eq!(quota_window_ratio(&snap.windows[0]), Some(0.3));
        assert_eq!(quota_window_ratio(&snap.windows[1]), None);
        assert_eq!(
            format_quota_window_detail(&snap.windows[0], snap.unit.as_deref()),
            "300 / 1000 Flows · 30%"
        );
        assert_eq!(
            format_quota_remaining(&snap.windows[0], snap.unit.as_deref()).as_deref(),
            Some("剩余 700 Flows")
        );
        assert_eq!(
            format_quota_window_detail(&snap.windows[1], snap.unit.as_deref()),
            "上限 20000 Flows"
        );
        assert_eq!(
            format_quota_window_detail(&snap.windows[2], snap.unit.as_deref()),
            "10 / 10 videos · 100%"
        );
        assert_eq!(primary_quota_max_ratio(snap), 0.3);
        assert_eq!(
            format_quota_reset(&snap.windows[0]).as_deref(),
            Some("重置 2026-12-09 12:00:00 UTC · 剩余 2 次重置")
        );
        assert_eq!(format_quota_reset(&snap.windows[1]), None);

        let target_ts = parse_iso8601_unix_secs("2026-12-09T12:00:00Z").expect("iso8601");
        assert_eq!(
            format_quota_reset_countdown(&snap.windows[0], target_ts - 8_100).as_deref(),
            Some("2 小时 15 分钟后重置 · 剩余 2 次重置")
        );
    }

    #[core::prelude::v1::test]
    fn actionable_unconfigured_surfaces_management_key_prompts_and_deduplicates_shared_pool() {
        let resp = ProviderQuotaResponse {
            fetched_at: 1_700_000_000,
            entries: vec![
                ProviderQuotaEntry {
                    plugin_id: "provider-zenmux".into(),
                    provider_id: "zenmux-builder".into(),
                    label: "ZenMux Builder".into(),
                    quota_pool: Some("zenmux-management".into()),
                    status: ProviderQuotaStatus::Unconfigured,
                    ..Default::default()
                },
                ProviderQuotaEntry {
                    plugin_id: "provider-zenmux".into(),
                    provider_id: "zenmux-payg".into(),
                    label: "ZenMux PayG".into(),
                    quota_pool: Some("zenmux-management".into()),
                    status: ProviderQuotaStatus::Unconfigured,
                    ..Default::default()
                },
                ProviderQuotaEntry {
                    plugin_id: "provider-minimax".into(),
                    provider_id: "minimax-global".into(),
                    label: "MiniMax Global".into(),
                    quota_pool: None,
                    status: ProviderQuotaStatus::Unconfigured,
                    ..Default::default()
                },
            ],
        };
        let prompts = actionable_unconfigured_quotas(&resp, &[]);
        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].provider_id, "zenmux-builder");
        assert_eq!(prompts[0].quota_pool.as_deref(), Some("zenmux-management"));
    }

    #[core::prelude::v1::test]
    fn telemetry_summary_and_trace_helpers_work_cleanly() {
        let rows = vec![
            TraceRow {
                request_id: "req_1".into(),
                started_at_ms: 1_700_000_100_000,
                kind: "inference".into(),
                agent: "claude".into(),
                target: "claude-sonnet-4".into(),
                actual_model: Some("claude-sonnet-4-20250514".into()),
                served_model: Some("claude-sonnet-4-20250514".into()),
                protocol: Some("openai_chat".into()),
                upstream_protocol: Some("anthropic".into()),
                translated: true,
                reasoning_effort: Some("high".into()),
                reasoning_tokens: Some(920),
                provider: "zenmux".into(),
                status: 200,
                total_ms: 2_400,
                ttft_ms: Some(400),
                input_tokens: Some(1_000),
                output_tokens: Some(200),
                cache_read_tokens: Some(800),
                cache_write_tokens: Some(100),
                chain: "claude → zenmux".into(),
                ..TraceRow::default()
            },
            TraceRow {
                request_id: "req_2".into(),
                started_at_ms: 1_700_000_200_000,
                kind: "inference".into(),
                agent: "codex".into(),
                target: "glm-4.7".into(),
                provider: "glm".into(),
                status: 200,
                total_ms: 1_200,
                ttft_ms: Some(200),
                input_tokens: Some(1_000),
                output_tokens: Some(100),
                cache_read_tokens: Some(400),
                cache_write_tokens: None,
                chain: "codex → glm".into(),
                ..TraceRow::default()
            },
            TraceRow {
                request_id: "req_3".into(),
                started_at_ms: 1_700_000_300_000,
                kind: "mcp".into(),
                agent: "claude".into(),
                target: "web_search".into(),
                provider: "MCP".into(),
                status: 200,
                total_ms: 350,
                chain: "claude → MCP".into(),
                ..TraceRow::default()
            },
        ];

        let sum = UsageTelemetrySummary::from_traces_at(&rows, 1_700_000_500);
        assert_eq!(sum.total_requests, 3);
        assert_eq!(sum.today_requests, 3);
        assert_eq!(sum.inference_requests, 2);
        assert_eq!(sum.mcp_requests, 1);
        assert_eq!(sum.total_tokens(), 2_300);
        assert_eq!(sum.reasoning_tokens, 920);
        assert_eq!(sum.cache_read_tokens, 1_200);
        assert_eq!(sum.cache_write_tokens, 100);
        assert_eq!(sum.cache_hit_rate_pct, Some(60.0));
        assert_eq!(sum.avg_ttft_ms, Some(300));
        assert_eq!(sum.p50_ttft_ms, Some(300));
        assert_eq!(sum.avg_latency_ms, Some(1_800));
        assert!((sum.output_tokens_per_sec.expect("tps") - 100.0).abs() < 1e-6);

        assert_eq!(
            trace_model_callout(&rows[0]).as_deref(),
            Some("claude-sonnet-4-20250514")
        );
        assert_eq!(trace_model_callout(&rows[1]), None);
        assert_eq!(
            format_trace_protocol(&rows[0]).as_deref(),
            Some("OpenAI → Anthropic")
        );
        assert_eq!(trace_cache_hit_pct(&rows[0]), Some(80));
        assert_eq!(format_effort_label("high"), "high");
        assert_eq!(format_effort_label("xhigh"), "xhigh");
        assert_eq!(format_effort_label("max"), "max");

        assert_eq!(format_token_count(950), "950");
        assert_eq!(format_token_count(12_400), "12.4K");
        assert_eq!(format_token_count(2_000_000), "2M");
        assert_eq!(format_duration_ms(420), "420 ms");
        assert_eq!(format_duration_ms(2_400), "2.4 s");
        assert_eq!(format_token_pair(Some(1_200), Some(180)), "1.2K / 180");
        assert_eq!(format_cache_pair(Some(800), None), "800 / 0");
        assert_eq!(format_cache_pair(None, None), "—");
    }

    #[core::prelude::v1::test]
    fn requests_list_section_disables_flex_shrink_to_prevent_scroll_collapse() {
        let mut section = requests_list_section(&crate::tokens::LIGHT);
        let style = section.style();
        assert_eq!(style.flex_shrink, Some(0.0));
        assert_eq!(style.overflow.y, Some(Overflow::Hidden));
    }

    #[core::prelude::v1::test]
    fn jsonl_and_plain_tracing_log_parser_filters_by_level_and_search() {
        let sample = [
            r#"{"ts":1700000000,"plugin":"gateway","level":"info","target":"zenpie_gateway::server","message":"服务启动完成"}"#,
            r#"{"ts":1700000065,"plugin":"provider-std","level":"warn","target":"","message":"upstream rate limited 429"}"#,
            r#"{"ts":1700000125,"plugin":"gateway","level":"error","target":"gateway","message":"proxy 502 bad gateway"}"#,
            "2026-12-10T14:28:12.345678Z  INFO zenpie_desktop::session: connected to local gateway",
            "2026-12-10 14:29:05 ERROR zenpie_desktop::daemonctl: failed to spawn daemon",
            "  caused by: port 3625 already in use",
            "[boot 1700000200] retrying local daemon startup",
        ]
        .join("\n");

        let all = parse_and_filter_log_tail(&sample, 0, "");
        assert_eq!(all.len(), 7);
        assert_eq!(all[0].ts_hms.as_deref(), Some("22:13:20"));
        assert_eq!(all[0].level, ParsedLogLevel::Info);
        assert_eq!(
            all[0].source.as_deref(),
            Some("gateway · zenpie_gateway::server")
        );
        assert_eq!(all[0].message, "服务启动完成");

        assert_eq!(all[1].level, ParsedLogLevel::Warn);
        assert_eq!(all[1].source.as_deref(), Some("provider-std"));

        assert_eq!(all[2].level, ParsedLogLevel::Error);
        assert_eq!(all[2].source.as_deref(), Some("gateway"));

        assert_eq!(all[3].ts_hms.as_deref(), Some("14:28:12"));
        assert_eq!(all[3].level, ParsedLogLevel::Info);
        assert_eq!(all[3].source.as_deref(), Some("zenpie_desktop::session"));
        assert_eq!(all[3].message, "connected to local gateway");

        assert_eq!(all[4].ts_hms.as_deref(), Some("14:29:05"));
        assert_eq!(all[4].level, ParsedLogLevel::Error);
        assert_eq!(all[5].level, ParsedLogLevel::Error);

        assert_eq!(all[6].source.as_deref(), Some("boot"));
        assert_eq!(all[6].level, ParsedLogLevel::Info);

        // Level filter: Info (1), Warn (2), Error (3, including indented continuation line!)
        let infos = parse_and_filter_log_tail(&sample, 1, "");
        assert_eq!(infos.len(), 3);
        let warns = parse_and_filter_log_tail(&sample, 2, "");
        assert_eq!(warns.len(), 1);
        assert_eq!(warns[0].message, "upstream rate limited 429");
        let errors = parse_and_filter_log_tail(&sample, 3, "");
        assert_eq!(errors.len(), 3);
        assert!(errors.iter().any(|l| l.message.contains("proxy 502")));
        assert!(errors.iter().any(|l| l.message.contains("port 3625")));

        // Search filter: Unicode Chinese + target module matching
        let zh_hits = parse_and_filter_log_tail(&sample, 0, "启动完成");
        assert_eq!(zh_hits.len(), 1);
        assert_eq!(zh_hits[0].message, "服务启动完成");

        let mod_hits = parse_and_filter_log_tail(&sample, 3, "daemonctl");
        assert_eq!(mod_hits.len(), 1);
        assert_eq!(mod_hits[0].message, "failed to spawn daemon");
    }

    #[core::prelude::v1::test]
    fn visual_logs_workspace_clicks_and_retention_inside_shell_scroll() {
        gpui_kit::run_test(
            1,
            &[],
            0,
            &mut |dispatcher, _seed| {
                let mut emitted = Vec::<Command>::new();
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                let cx = &mut cx;
                cx.update(gpui_kit::component::init);

                let (mut live, mut cmd_rx) = LiveMatrix::new_for_test();
                live.sse_connected = true;
                live.logs = vec![
                    LogEntry {
                        ts: 1_700_000_000,
                        plugin: "gateway".into(),
                        level: "info".into(),
                        target: "server".into(),
                        message: "listening on 127.0.0.1:3625".into(),
                    },
                    LogEntry {
                        ts: 1_700_000_010,
                        plugin: "gateway".into(),
                        level: "error".into(),
                        target: "upstream".into(),
                        message: "upstream timeout".into(),
                    },
                ];
                live.log_files = vec![
                    LogFileInfo {
                        name: "zenpie-gateway.2026-12-10.log".into(),
                        path: "~/.zenpie/logs/zenpie-gateway.2026-12-10.log".into(),
                        size_bytes: 2048,
                        modified_at: 1_700_000_100,
                    },
                    LogFileInfo {
                        name: "zenpie-2026-12-10.jsonl".into(),
                        path: "~/.zenpie/logs/zenpie-2026-12-10.jsonl".into(),
                        size_bytes: 4096,
                        modified_at: 1_700_000_050,
                    },
                ];
                live.selected_log_file = Some("zenpie-gateway.2026-12-10.log".into());

                let (shell, cx) = cx.add_window_view(|_, _| {
                    let mut s = ShellView::new(PageId::Logs, ThemeMode::Light, false);
                    s.reduce_motion = true;
                    s.live = Some(live);
                    s
                });
                let cx: &mut VisualTestContext = cx;
                let draw = |cx: &mut VisualTestContext| {
                    cx.run_until_parked();
                    cx.update(|window, cx| {
                        _ = window.draw(cx);
                    });
                };
                // Draw multiple frames so any WeakEntity regression would drop LogsWorkspaceView.
                draw(cx);
                draw(cx);

                // Click Info, Warn, Error level pills in Live Stream mode.
                for (sel, expected) in [
                    ("logs-level-1", 1usize),
                    ("logs-level-2", 2),
                    ("logs-level-3", 3),
                ] {
                    let b = cx.debug_bounds(sel).expect("level pill bounds");
                    cx.simulate_click(b.center(), gpui_kit::Modifiers::none());
                    draw(cx);
                    let cur = shell.read_with(cx, |s, cx| {
                        s.logs_view
                            .borrow()
                            .as_ref()
                            .expect("strong logs_view")
                            .read(cx)
                            .level_filter
                    });
                    assert_eq!(cur, expected);
                }

                // Switch to Local Log Files (`logs-mode-1`) -> emits LoadLogFiles & LoadLogTail,
                // and keeps level filter pills visible in file browser mode!
                let mode1 = cx
                    .debug_bounds("logs-mode-1")
                    .expect("local log files mode button");
                cx.simulate_click(mode1.center(), gpui_kit::Modifiers::none());
                draw(cx);
                assert!(
                    cx.debug_bounds("logs-level-0").is_some()
                        && cx.debug_bounds("logs-level-3").is_some(),
                    "level filter must remain visible in Local Log Files mode"
                );

                // Click 2nd file row (`log-file-1`) -> updates selection & preserves it across sync().
                let file1 = cx.debug_bounds("log-file-1").expect("second log file row");
                cx.simulate_click(file1.center(), gpui_kit::Modifiers::none());
                draw(cx);
                // Force a parent ShellView notify (simulating unrelated SSE update before LogTail arrives)
                shell.update(cx, |_, cx| cx.notify());
                draw(cx);
                let (sel_file, loading) = shell.read_with(cx, |s, cx| {
                    let v = s
                        .logs_view
                        .borrow()
                        .as_ref()
                        .expect("strong logs_view")
                        .read(cx);
                    (v.selected_log_file.clone(), v.log_tail_loading)
                });
                assert_eq!(sel_file.as_deref(), Some("zenpie-2026-12-10.jsonl"));
                assert!(loading, "log_tail_loading must not be clobbered by sync()");

                // Click `打开日志文件夹` (`logs-open-dir`) -> emits Command::OpenLogsDir.
                let open_btn = cx
                    .debug_bounds("logs-open-dir")
                    .expect("open logs dir button");
                cx.simulate_click(open_btn.center(), gpui_kit::Modifiers::none());
                draw(cx);

                while let Ok(cmd) = cmd_rx.try_recv() {
                    emitted.push(cmd);
                }

                assert!(
                    emitted.iter().any(|c| matches!(c, Command::LoadLogFiles)),
                    "expected Command::LoadLogFiles, got: {emitted:?}"
                );
                assert!(
                    emitted.iter().any(|c| matches!(
                        c,
                        Command::LoadLogTail { file, lines: 300 } if file == "zenpie-2026-12-10.jsonl"
                    )),
                    "expected Command::LoadLogTail for zenpie-2026-12-10.jsonl, got: {emitted:?}"
                );
                assert!(
                    emitted.iter().any(|c| matches!(c, Command::OpenLogsDir)),
                    "expected Command::OpenLogsDir, got: {emitted:?}"
                );
            },
            None,
        );
    }
}
