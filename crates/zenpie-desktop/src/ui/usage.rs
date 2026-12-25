pub mod context_card;
pub mod context_card_viz;
pub mod log_parser;
mod logs;
pub mod mismatch;
pub mod overview;
pub mod requests;
pub mod trace_drawer;

use super::ShellView;
use crate::federation::TraceRow;
use crate::shell::PageId;
use crate::tokens::Palette;
use crate::ui::components::{ModalSize, modal_window};
use crate::ui::motion::modal_progress;
use cpui::Ui;
pub use desktop_model::format::{format_duration_ms, format_token_count};
pub(in crate::ui) use logs::LogsWorkspaceState;
pub(in crate::ui) use requests::{
    ReasoningBadgeTone, format_row_reasoning_badge, trace_cache_hit_pct,
    trace_model_window_and_reasoning, trace_output_tps,
};
use std::collections::BTreeSet;
use zenpie_api::{
    PoolStatus, ProviderQuotaEntry, ProviderQuotaResponse, ProviderQuotaSnapshot,
    ProviderQuotaStatus, ProviderQuotaWindow,
};
pub use zenpie_x::local_time::split_iso8601_time_and_offset;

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
            s.error_requests += usize::from(t.status >= 400 || t.error_summary.is_some());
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
            if t.input_tokens.is_some()
                || t.cache_read_tokens.is_some()
                || t.cache_write_tokens.is_some()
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
        .saturating_add(t.cache_write_tokens.unwrap_or(0));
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
                total_ms
            } else {
                decode_ms
            }
        }
        _ => total_ms,
    }
}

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
    let (y, mo, d, h, m, s, off) = zenpie_x::local_time::civil_local_from_unix_secs(ms / 1_000);
    let (sign, abs) = (if off >= 0 { '+' } else { '-' }, off.unsigned_abs());
    Some(format!(
        "{y:04}-{mo:02}-{d:02} {h:02}:{m:02}:{s:02} (UTC{sign}{:02}:{:02})",
        abs / 3_600,
        (abs % 3_600) / 60
    ))
}

pub fn format_request_usd(amount: f64) -> String {
    if amount.is_finite() && (0.0001..1.0).contains(&amount.abs()) {
        return format!(
            "{}${:.4}",
            if amount < 0.0 { "-" } else { "" },
            amount.abs()
        );
    }
    format_usd(amount)
}

pub fn format_usd(amount: f64) -> String {
    if !amount.is_finite() || amount.abs() < 1e-9 {
        return "$0.00".into();
    }
    let (sign, abs) = (if amount < 0.0 { "-" } else { "" }, amount.abs());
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
    let mut seen = BTreeSet::new();
    resp.entries
        .iter()
        .filter(|e| {
            if !matches!(e.status, ProviderQuotaStatus::Unconfigured) {
                return false;
            }
            let pool = e
                .quota_pool
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty());
            let has_key = keypools
                .iter()
                .any(|kp| kp.plugin == e.plugin_id && !kp.keys.is_empty());
            (pool.is_some() || has_key)
                && pool.is_none_or(|p| seen.insert((e.plugin_id.as_str(), p)))
        })
        .collect()
}

pub fn quota_window_ratio(win: &ProviderQuotaWindow) -> Option<f32> {
    if let Some(pct) = win.usage_percent
        && pct.is_finite()
    {
        return Some((pct / 100.0).clamp(0.0, 1.0) as f32);
    }
    if let (Some(u), Some(l)) = (win.used, win.limit)
        && u.is_finite()
        && l.is_finite()
        && l > 0.0
    {
        return Some((u / l).clamp(0.0, 1.0) as f32);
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
    let a = v.abs();
    let s = if a >= 100.0 {
        format!("{v:.1}")
    } else if a >= 1.0 {
        format!("{v:.2}")
    } else {
        format!("{v:.4}")
    };
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

pub fn format_quota_money(amount: f64, currency: Option<&str>) -> String {
    let cur = currency.unwrap_or("").trim();
    let sign = if amount < 0.0 { "-" } else { "" };
    if cur.eq_ignore_ascii_case("usd") || cur == "$" {
        format!("{sign}${:.4}", amount.abs())
    } else if cur.eq_ignore_ascii_case("cny") || cur.eq_ignore_ascii_case("rmb") || cur == "¥" {
        format!("{sign}¥{:.2}", amount.abs())
    } else if !cur.is_empty() {
        format!("{} {}", format_quota_number(amount), cur.to_uppercase())
    } else {
        format_quota_number(amount)
    }
}

pub fn format_quota_balance(snap: &ProviderQuotaSnapshot) -> Option<String> {
    if let Some(b) = snap.balance.filter(|v| v.is_finite()) {
        return Some(format_quota_money(
            b,
            snap.currency.as_deref().or(snap.unit.as_deref()),
        ));
    }
    if snap.windows.is_empty() {
        return snap
            .display
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.chars().count() <= 18)
            .map(str::to_string);
    }
    None
}

pub fn format_quota_expiry_date(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(secs) = parse_iso8601_unix_secs(trimmed) {
        let (y, mo, d, _, _, _, _) = zenpie_x::local_time::civil_local_from_unix_secs(secs);
        return Some(format!("{y:04}-{mo:02}-{d:02} 到期"));
    }
    let prefix = trimmed.get(..10)?;
    let b = prefix.as_bytes();
    if b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
    {
        return Some(format!("{prefix} 到期"));
    }
    None
}

fn quota_unit_suffix(win: &ProviderQuotaWindow, unit: Option<&str>) -> String {
    win.unit
        .as_deref()
        .or(unit)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|u| format!(" {u}"))
        .unwrap_or_default()
}

pub fn format_quota_window_detail(win: &ProviderQuotaWindow, unit: Option<&str>) -> String {
    let u_suf = quota_unit_suffix(win, unit);
    let pct =
        quota_window_ratio(win).map(|r| format!("{}%", format_quota_number(r as f64 * 100.0)));
    let base = match (win.used, win.limit) {
        (Some(u), Some(l)) => Some(format!(
            "{} / {}{u_suf}",
            format_quota_number(u),
            format_quota_number(l)
        )),
        (None, Some(l)) => Some(format!("上限 {}{u_suf}", format_quota_number(l))),
        (Some(u), None) => Some(format!("已用 {}{u_suf}", format_quota_number(u))),
        (None, None) => None,
    };
    match (base, pct) {
        (Some(b), Some(p)) => format!("{b} · {p}"),
        (Some(b), None) => b,
        (None, Some(p)) => p,
        (None, None) => "—".into(),
    }
}

pub fn format_quota_remaining(win: &ProviderQuotaWindow, unit: Option<&str>) -> Option<String> {
    let (Some(u), Some(l)) = (win.used, win.limit) else {
        return None;
    };
    (u.is_finite() && l.is_finite() && l > 0.0).then(|| {
        format!(
            "剩余 {}{}",
            format_quota_number((l - u).max(0.0)),
            quota_unit_suffix(win, unit)
        )
    })
}

pub fn format_quota_reset_countdown(win: &ProviderQuotaWindow, now_secs: u64) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(ts) = win
        .resets_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if let Some(target) = parse_iso8601_unix_secs(ts) {
            let diff = target.saturating_sub(now_secs);
            parts.push(if diff >= 86_400 {
                let (d, h) = (diff / 86_400, (diff % 86_400) / 3_600);
                if h > 0 {
                    format!("{d} 天 {h} 小时后重置")
                } else {
                    format!("{d} 天后重置")
                }
            } else if diff >= 3_600 {
                let (h, m) = (diff / 3_600, (diff % 3_600) / 60);
                if m > 0 {
                    format!("{h} 小时 {m} 分钟后重置")
                } else {
                    format!("{h} 小时后重置")
                }
            } else if diff >= 60 {
                format!("{} 分钟后重置", diff / 60)
            } else {
                "即将重置".into()
            });
        } else {
            let compact = ts
                .strip_suffix('Z')
                .map(|s| format!("{} UTC", s.replace('T', " ")))
                .unwrap_or_else(|| ts.replace('T', " "));
            parts.push(format!("重置 {compact}"));
        }
    }
    if let Some(rem) = win.remaining_resets.filter(|&r| r > 0) {
        parts.push(format!("剩余 {rem} 次重置"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub(in crate::ui) struct TraceModalOutcome {
    pub(in crate::ui) close: bool,
    pub(in crate::ui) copy_request_id: Option<String>,
    pub(in crate::ui) fetch_preview: Option<(String, Option<String>, Option<String>)>,
}

pub(in crate::ui) struct TraceModalInput<'a> {
    pub(in crate::ui) modal_key: &'static str,
    pub(in crate::ui) trace: &'a TraceRow,
    pub(in crate::ui) hide_accounts: bool,
    pub(in crate::ui) reduce_motion: bool,
    pub(in crate::ui) allow_escape: bool,
    pub(in crate::ui) detail: Option<&'a zenpie_api::TraceDetailDto>,
    pub(in crate::ui) detail_loading: bool,
    pub(in crate::ui) context_window: Option<u64>,
    pub(in crate::ui) supports_reasoning: Option<bool>,
    pub(in crate::ui) card_state: &'a mut context_card::ContextCardState,
}

pub(in crate::ui) fn render_selected_trace_modal(
    ui: &mut Ui<'_>,
    p: &Palette,
    input: TraceModalInput<'_>,
) -> TraceModalOutcome {
    let progress = modal_progress(ui, input.modal_key, true, input.reduce_motion);
    let modal = modal_window(
        ui,
        p,
        ModalSize::Detail,
        progress,
        input.allow_escape,
        |ui| {
            trace_drawer::render_trace_drawer(
                ui,
                p,
                input.trace,
                input.hide_accounts,
                Some(trace_drawer::TraceDrawerContext {
                    detail: input.detail,
                    detail_loading: input.detail_loading,
                    context_window: input.context_window,
                    supports_reasoning: input.supports_reasoning,
                    card_state: input.card_state,
                }),
            )
        },
    );
    TraceModalOutcome {
        close: modal.inner.close_clicked || modal.should_close(),
        copy_request_id: modal.inner.copy_request_id,
        fetch_preview: modal.inner.fetch_preview,
    }
}

impl ShellView {
    pub(in crate::ui) fn select_trace(&mut self, trace_id: Option<String>) {
        if let Some(live) = &mut self.live {
            match &trace_id {
                Some(id) => live.usage.ensure_trace_detail_loaded(id, &live.tx),
                None => live.usage.clear_trace_detail(),
            }
            live.selected_trace_id = trace_id;
        }
    }

    pub(super) fn live_usage(&mut self, ui: &mut Ui<'_>) {
        match self.page {
            PageId::Requests => self.live_requests_page(ui),
            PageId::Logs => self.live_logs_page(ui),
            _ => self.live_usage_overview_page(ui),
        }
    }
}
