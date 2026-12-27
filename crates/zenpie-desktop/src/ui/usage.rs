pub mod context_card;
pub mod context_card_viz;
mod logs;
pub mod overview;
pub mod requests;
pub mod trace_drawer;
pub use desktop_model::viewmodels::{usage_log_parser as log_parser, usage_mismatch as mismatch};

use super::ShellView;
use crate::ui::components::{ModalSize, modal_window};
use crate::ui::motion::modal_progress;
use cpui::Ui;
use desktop_model::federation::TraceRow;
pub use desktop_model::format::{
    MIN_DECODE_MS, SUSPICIOUS_COLLAPSED_TPS, effective_gen_ms, format_duration_ms,
    format_timestamp_hms, format_token_count,
};
use desktop_model::shell::PageId;
use desktop_model::tokens::Palette;
pub use desktop_model::viewmodels::usage_summary::{
    UsageTelemetrySummary, normalized_trace_input_tokens,
};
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

pub fn parse_iso8601_unix_secs(raw: &str) -> Option<u64> {
    desktop_model::util::parse_iso8601_unix_secs(raw, false)
}

pub fn format_timestamp_full(ms: u64) -> Option<String> {
    if ms == 0 {
        return None;
    }
    let (y, mo, d, h, m, s, off) = desktop_model::util::civil_local_from_unix_secs(ms / 1_000);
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
        desktop_model::util::civil_local_from_unix_secs(bucket_start_ms / 1_000);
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
    let (_, mo, d, h, m, _, _) = desktop_model::util::civil_local_from_unix_secs(secs);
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

pub fn resolve_remote_node_label(node_name: Option<&str>, node_id: &str) -> String {
    node_name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| node_id.trim())
        .to_string()
}

pub fn actionable_unconfigured_quotas<'a>(
    resp: &'a ProviderQuotaResponse,
    keypools: &[PoolStatus],
) -> Vec<&'a ProviderQuotaEntry> {
    let mut seen = BTreeSet::new();
    resp.entries
        .iter()
        .filter(|e| {
            if e.node_id.is_some() || !matches!(e.status, ProviderQuotaStatus::Unconfigured) {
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
        let (y, mo, d, _, _, _, _) = desktop_model::util::civil_local_from_unix_secs(secs);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn make_entry(
        node_id: Option<&str>,
        plugin_id: &str,
        provider_id: &str,
        status: ProviderQuotaStatus,
        quota_pool: Option<&str>,
    ) -> ProviderQuotaEntry {
        ProviderQuotaEntry {
            plugin_id: plugin_id.into(),
            provider_id: provider_id.into(),
            label: provider_id.into(),
            quota_pool: quota_pool.map(str::to_string),
            status,
            node_id: node_id.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn actionable_unconfigured_quotas_excludes_remote_entries() {
        let resp = ProviderQuotaResponse {
            fetched_at: 1_700_000_000,
            entries: vec![
                make_entry(
                    None,
                    "provider-openai",
                    "openai",
                    ProviderQuotaStatus::Unconfigured,
                    Some("admin"),
                ),
                make_entry(
                    Some("hk"),
                    "provider-openai",
                    "openai",
                    ProviderQuotaStatus::Unconfigured,
                    Some("admin"),
                ),
                make_entry(
                    Some("us"),
                    "provider-anthropic",
                    "anthropic",
                    ProviderQuotaStatus::Unconfigured,
                    Some("admin"),
                ),
                make_entry(
                    None,
                    "provider-anthropic",
                    "anthropic",
                    ProviderQuotaStatus::Ok,
                    Some("admin"),
                ),
            ],
            remote_nodes: vec![],
        };

        let actionable = actionable_unconfigured_quotas(&resp, &[]);
        assert_eq!(actionable.len(), 1);
        assert_eq!(actionable[0].node_id, None);
        assert_eq!(actionable[0].provider_id, "openai");
    }

    #[test]
    fn resolve_remote_node_label_prefers_trimmed_name_and_falls_back_to_id() {
        assert_eq!(
            resolve_remote_node_label(Some("  香港网关  "), "hk-01"),
            "香港网关"
        );
        assert_eq!(resolve_remote_node_label(Some("   "), "hk-01"), "hk-01");
        assert_eq!(resolve_remote_node_label(None, " us-west "), "us-west");
    }
}
